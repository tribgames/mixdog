//! The context-pressure state of a session: the usage snapshot and the provider baseline that
//! later pressure checks add growth estimates to.
//!
//! Every operation is a pure function from the session header to a [`HeaderPatch`], which the store
//! applies as one header change: `unset` keys are removed first, then `set` is merged.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::OnceLock;

use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ProviderReplay;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_js::JsRegex;
use mixdog_js::math::round;
use mixdog_protocol::ProviderId;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use super::estimate::IMAGE_TOKEN_ALLOWANCE;
use super::estimate::MessageMeter;
use super::execution_tail::MessageRows;
use super::tool_schema::RequestTools;
use super::tool_schema::estimate_request_reserve_tokens;
use super::tool_schema::tool_schema_signature;
use crate::message::AgentMessage;
use crate::message_row::role_name;

mod ask_usage;
mod composition;
mod inspection;
mod reasoning;
mod rows;
mod status;
mod usage_metrics;

pub use ask_usage::Books;
pub use ask_usage::Settled;
pub use ask_usage::check_change;
pub use ask_usage::estimate_transcript_context_usage;
pub use ask_usage::pass_change;
pub use ask_usage::send_pressure;
pub use ask_usage::settled_change;
pub use ask_usage::turn_started;
pub use ask_usage::usage_change;
pub use ask_usage::with_prompt_cache_evidence;
pub use composition::CountSource;
pub use composition::FixedContent;
pub use composition::FixedPart;
pub use composition::TOOL_OVERHEAD_CATEGORY;
pub use composition::fixed_parts;
pub use composition::with_composition;
pub use inspection::Inspections;
pub use inspection::TextCounter;
pub use rows::AttachmentBytes;
pub use rows::BlobError;
pub(crate) use rows::node_base64;
pub use rows::restore_turn_checkpoint_context_state_rows;
pub use rows::rows_exact_signature;
pub use rows::rows_shape_signature;
pub use rows::{clean_image_mime, image_descriptor, image_identity};
pub use status::After;
pub use status::Archived;
pub use status::COMPACT_NO_WINDOW;
pub use status::COMPACTION_CONFIG_KEYS;
pub use status::CommitInput;
pub use status::Committed;
pub use status::CompactionPlan;
pub use status::Failed;
pub use status::Route;
pub use status::StageMeta;
pub use status::StatusInput;
pub use status::SummaryFacts;
pub use status::TRANSCRIPT_MOVED_ERROR;
pub use status::baseline_message_count;
pub use status::commit_compaction;
pub use status::compact_telemetry;
pub use status::compaction_plan;
pub use status::context_status;
pub use status::current_provider_reading;
pub use status::failed_compaction;
pub use status::forced_target_budget;
pub use status::post_compact_snapshot;
pub use status::pre_send_check;
pub use status::provider_pressure;
pub use status::provider_token_calibration;
pub use status::provider_token_ratio;
pub use status::single_shot_consumed;
pub use status::summarize_messages;
pub use status::unanchored_after_restart;
pub use status::usage_totals;
pub use usage_metrics::ContextSize;
pub use usage_metrics::SUMMARY_SOURCE;
pub use usage_metrics::TerminalUsage;
pub use usage_metrics::bump_epoch;
pub use usage_metrics::bump_turn_id;
pub use usage_metrics::context_size;
pub use usage_metrics::conversation_cache_hit;
pub use usage_metrics::counts_a_turn;
pub use usage_metrics::first_hop;
pub use usage_metrics::fold_usage_readout;
pub use usage_metrics::iteration_metrics;
pub use usage_metrics::measured_context_tokens;
pub use usage_metrics::terminal_usage;
pub use usage_metrics::uncached_input_tokens;

/// A session header: its fields under Node's names.
pub type Header = Map<String, Value>;

const CONTEXT_USAGE_SNAPSHOT_VERSION: u64 = 1;
const TURN_CONTEXT_STATE_VERSION: u64 = 1;

/// One atomic header change.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HeaderPatch {
    pub set: Header,
    pub unset: Vec<String>,
}

impl HeaderPatch {
    fn put(&mut self, key: &str, value: Value) {
        self.unset.retain(|k| k != key);
        self.set.insert(key.to_owned(), value);
    }

    fn remove(&mut self, key: &str) {
        self.set.shift_remove(key);
        if !self.unset.iter().any(|k| k == key) {
            self.unset.push(key.to_owned());
        }
    }

    /// The header after this change.
    pub fn apply(&self, header: &mut Header) {
        for key in &self.unset {
            header.shift_remove(key);
        }
        for (key, value) in &self.set {
            header.insert(key.clone(), value.clone());
        }
    }
}

// --- JS coercions ---------------------------------------------------------

use mixdog_js::truthy_opt as truthy;

/// `a || b`.
fn or<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a Value> {
    if truthy(a) { a } else { b }
}

/// `a || null`.
fn or_null(a: Option<&Value>) -> Value {
    if truthy(a) { a.cloned().unwrap_or(Value::Null) } else { Value::Null }
}

/// `Number(value)`.
fn number(value: Option<&Value>) -> f64 {
    mixdog_js::to_number_of(value)
}

/// `Number(value) || 0`.
fn number_or_zero(value: Option<&Value>) -> f64 {
    let n = number(value);
    if n.is_nan() { 0.0 } else { n }
}

/// `Math.max(0, Math.round(Number(value) || 0))`.
fn rounded_count(value: Option<&Value>) -> f64 {
    round(number_or_zero(value)).max(0.0)
}

/// `positiveInt(value)`.
fn positive_int(value: Option<&Value>) -> Option<f64> {
    let floored = number(value).floor();
    (floored.is_finite() && floored >= 1.0).then_some(floored)
}

fn int_or_null(value: Option<f64>) -> Value {
    value.map_or(Value::Null, mixdog_js::json_number)
}

/// `String(value || '')`.
fn string_or_empty(value: Option<&Value>) -> String {
    if truthy(value) { value.map(mixdog_js::value_to_string).unwrap_or_default() } else { String::new() }
}

fn num(value: f64) -> Value {
    mixdog_js::json_number(value)
}

// --- Transcript signatures --------------------------------------------------

/// One image of a message as Node's media normalizer describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageDescriptor {
    /// Hash of what the image is (inline bytes, url, file id, attachment reference).
    pub identity: String,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub detail: String,
    /// The size a stored image has in its file. It is no part of the signatures: the ones on record were taken without it.
    pub stored_size: Option<(f64, f64)>,
}

impl ImageDescriptor {
    fn stated_size(&self) -> Option<(f64, f64)> {
        self.width.zip(self.height).filter(|(w, h)| *w != 0.0 && *h != 0.0)
    }

    fn size(&self) -> Option<(f64, f64)> {
        self.stated_size().or(self.stored_size)
    }

    fn allowance(&self) -> u64 {
        image_allowance(self.size())
    }

    /// The allowance the signatures hold, on record without the stored size.
    fn signed_allowance(&self) -> u64 {
        image_allowance(self.stated_size())
    }

    fn json(&self) -> Value {
        json!({
            "identity": self.identity,
            "width": int_or_null(self.width),
            "height": int_or_null(self.height),
            "detail": self.detail,
        })
    }
}

/// `imageDescriptorAllowance`: pixels bill as `w*h/750`, capped at the vision ceiling.
fn image_allowance(size: Option<(f64, f64)>) -> u64 {
    size.map_or(IMAGE_TOKEN_ALLOWANCE, |(w, h)| IMAGE_TOKEN_ALLOWANCE.min((w * h / 750.0).ceil() as u64))
}

/// Describes the images of a message (its content parts and the native blocks it replays);
/// implemented by the owner of the attachment store, which alone knows the image forms.
pub trait ImageIdentities: Send + Sync {
    fn images(&self, message: &AgentMessage) -> Vec<ImageDescriptor>;
}

static STORED_MEDIA_PLACEHOLDER: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\[(?:Image|File) omitted from stored history[^\]]*\]", "g"));

/// `text.replace(/\[(?:Image|File) omitted from stored history[^\]]*\]/g, ' ')
/// .replace(/\s+/g, ' ').trim()`, and how many placeholders it replaced.
fn shape_text(text: &str) -> (String, u64) {
    let mut placeholders = 0;
    let mut replaced = String::with_capacity(text.len());
    let mut from = 0;
    for found in STORED_MEDIA_PLACEHOLDER.find_iter(text) {
        replaced.push_str(&text[from..found.start]);
        replaced.push(' ');
        from = found.end;
        placeholders += 1;
    }
    replaced.push_str(&text[from..]);
    let mut out = String::with_capacity(replaced.len());
    let mut pending_space = false;
    for c in replaced.chars() {
        if mixdog_js::is_js_space(c) {
            pending_space = !out.is_empty();
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(c);
        }
    }
    (out, placeholders)
}

const MAX_CACHED_SIGNATURE_CHAINS: usize = 8;
const MAX_CACHED_STEPS_PER_CHAIN: usize = 4_096;
const MAX_SIGNATURE_CACHE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
enum SignatureKind {
    Exact,
    Shape,
}

/// Wire fields read by `MessageMeter::estimate_text` and `TranscriptSigner`.
struct CachedMessageKey {
    role: Role,
    tool_call_id: Option<String>,
    content: Content,
    tool_calls: Vec<ToolCall>,
    thinking_blocks: Option<Value>,
    assistant_blocks: Option<Value>,
    provider_replay: Vec<Arc<ProviderReplay>>,
}

impl CachedMessageKey {
    fn from_message(m: &Message) -> Self {
        Self {
            role: m.role,
            tool_call_id: m.tool_call_id.clone(),
            content: m.content.clone(),
            tool_calls: m.tool_calls.clone(),
            thinking_blocks: m.thinking_blocks.clone(),
            assistant_blocks: m.assistant_blocks.clone(),
            provider_replay: m.provider_replay().to_vec(),
        }
    }

    fn matches(&self, m: &Message) -> bool {
        self.role == m.role
            && self.tool_call_id == m.tool_call_id
            && crate::prefix_guard::content_eq_ordered(&self.content, &m.content)
            && crate::prefix_guard::tool_calls_eq_ordered(&self.tool_calls, &m.tool_calls)
            && crate::prefix_guard::opt_json_eq_ordered(self.thinking_blocks.as_ref(), m.thinking_blocks.as_ref())
            && crate::prefix_guard::opt_json_eq_ordered(self.assistant_blocks.as_ref(), m.assistant_blocks.as_ref())
            && crate::prefix_guard::provider_replay_eq_ordered(&self.provider_replay, m.provider_replay())
    }
}

struct CachedStep {
    key: CachedMessageKey,
    media_part_texts: Vec<String>,
    images: Vec<ImageDescriptor>,
    approx_bytes: usize,
    exact_state: OnceLock<Sha256>,
    shape_state: OnceLock<Sha256>,
}

impl CachedStep {
    fn state(&self, kind: SignatureKind) -> &OnceLock<Sha256> {
        match kind {
            SignatureKind::Exact => &self.exact_state,
            SignatureKind::Shape => &self.shape_state,
        }
    }
}

struct CachedChain {
    replay_owner: ProviderId,
    steps: Vec<Arc<CachedStep>>,
    approx_bytes: usize,
}

static SIGNATURE_CACHE: LazyLock<Mutex<VecDeque<CachedChain>>> = LazyLock::new(|| Mutex::new(VecDeque::new()));

fn insert_signature_chain(cache: &mut VecDeque<CachedChain>, chain: CachedChain, matched: usize, max_chains: usize, max_bytes: usize) {
    if chain.steps.is_empty() || chain.approx_bytes > max_bytes {
        return;
    }
    let existing = if matched > 0 && matched <= chain.steps.len() {
        let anchor = &chain.steps[matched - 1];
        cache
            .iter()
            .position(|entry| entry.replay_owner == chain.replay_owner && entry.steps.len() == matched && Arc::ptr_eq(&entry.steps[matched - 1], anchor))
    } else {
        None
    };
    if let Some(idx) = existing {
        cache.remove(idx);
    }
    cache.push_front(chain);
    let mut total_bytes: usize = cache.iter().map(|c| c.approx_bytes).sum();
    while cache.len() > max_chains || (cache.len() > 1 && total_bytes > max_bytes) {
        if let Some(evicted) = cache.pop_back() {
            total_bytes = total_bytes.saturating_sub(evicted.approx_bytes);
        } else {
            break;
        }
    }
}

fn media_part_texts(meter: &MessageMeter<'_>, m: &Message) -> Vec<String> {
    match &m.content {
        Content::Text(_) => Vec::new(),
        Content::Parts(parts) => parts.iter().filter(|p| !matches!(p, ContentPart::Text(_, _))).map(|p| meter.media.part(p).text).collect(),
    }
}

fn finish_sha256_hex(hash: Sha256) -> String {
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn hash_message_identity(hash: &mut Sha256, kind: SignatureKind, meter: &MessageMeter<'_>, m: &AgentMessage, images: &[ImageDescriptor]) {
    let identity = match kind {
        SignatureKind::Exact => {
            let allowance: u64 = images.iter().map(ImageDescriptor::signed_allowance).sum();
            // The text moves into the identity: `json!` would copy it.
            Value::Array(vec![
                Value::from(role_name(m.role())),
                Value::from(m.tool_call_id().unwrap_or_default()),
                Value::String(meter.estimate_text(m)),
                Value::from(allowance),
                Value::Array(images.iter().map(ImageDescriptor::json).collect()),
            ])
        }
        SignatureKind::Shape => {
            let (text, placeholders) = shape_text(&meter.estimate_text(m));
            // The text moves into the identity: `json!` would copy it.
            Value::Array(vec![
                Value::from(role_name(m.role())),
                Value::from(m.tool_call_id().unwrap_or_default()),
                Value::String(text),
                Value::from(images.len() as u64 + placeholders),
            ])
        }
    };
    hash.update(mixdog_js::json_stringify(&identity).as_bytes());
    hash.update([0u8]);
}

/// sha256 over `JSON(identity) + '\0'` of each message identity, in order (hex).
fn digest_identities(identities: impl Iterator<Item = Value>) -> String {
    let mut hash = Sha256::new();
    for identity in identities {
        hash.update(mixdog_js::json_stringify(&identity).as_bytes());
        hash.update([0u8]);
    }
    finish_sha256_hex(hash)
}

/// `contextMessagesSignature` / `contextMessagesShapeSignature`: sha256 over
/// `JSON(identity(message)) + '\0'` for each message of the slice, in order.
pub struct TranscriptSigner<'a> {
    pub meter: &'a MessageMeter<'a>,
    pub images: &'a dyn ImageIdentities,
    /// The stored row of a message (the snapshot's tail id is read from it).
    pub rows: &'a dyn MessageRows,
}

impl TranscriptSigner<'_> {
    fn sign_cached(&self, messages: &[AgentMessage], kind: SignatureKind) -> String {
        if messages.is_empty() {
            return finish_sha256_hex(Sha256::new());
        }
        let candidates: Vec<Vec<Arc<CachedStep>>> = {
            let cache = SIGNATURE_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            cache
                .iter()
                .filter(|chain| {
                    chain.replay_owner == *self.meter.replay_owner && chain.steps.first().is_some_and(|step| step.key.matches(&messages[0].message))
                })
                .map(|chain| chain.steps.clone())
                .collect()
        };

        let mut best_steps: Vec<Arc<CachedStep>> = Vec::new();
        let mut matched = 0usize;
        for steps in candidates {
            let limit = steps.len().min(messages.len());
            let mut prefix = 0usize;
            while prefix < limit {
                let step = &steps[prefix];
                let msg = &messages[prefix];
                if !step.key.matches(&msg.message)
                    || step.media_part_texts != media_part_texts(self.meter, &msg.message)
                    || step.images != self.images.images(msg)
                {
                    break;
                }
                prefix += 1;
            }
            if prefix > matched {
                matched = prefix;
                best_steps = steps;
                if matched == messages.len() {
                    break;
                }
            }
        }

        let mut have_state = matched;
        while have_state > 0 && best_steps[have_state - 1].state(kind).get().is_none() {
            have_state -= 1;
        }
        if have_state == messages.len() {
            return finish_sha256_hex(best_steps[messages.len() - 1].state(kind).get().expect("checked").clone());
        }

        let mut hash = if have_state > 0 { best_steps[have_state - 1].state(kind).get().expect("checked").clone() } else { Sha256::new() };

        for i in have_state..matched {
            hash_message_identity(&mut hash, kind, self.meter, &messages[i], &best_steps[i].images);
            let _ = best_steps[i].state(kind).set(hash.clone());
        }
        if matched == messages.len() {
            return finish_sha256_hex(hash);
        }

        let mut chain_bytes: usize = best_steps[..matched].iter().fold(0usize, |acc, s| acc.saturating_add(s.approx_bytes));
        let mut cacheable = messages.len() <= MAX_CACHED_STEPS_PER_CHAIN && chain_bytes <= MAX_SIGNATURE_CACHE_BYTES;
        let mut new_steps = if cacheable {
            let mut steps = Vec::with_capacity(messages.len());
            steps.extend_from_slice(&best_steps[..matched]);
            steps
        } else {
            Vec::new()
        };

        for msg in &messages[matched..] {
            let images = self.images.images(msg);
            hash_message_identity(&mut hash, kind, self.meter, msg, &images);
            if cacheable {
                let base_bytes = std::mem::size_of::<CachedStep>().saturating_add(crate::prefix_guard::approx_message_bytes(&msg.message)).saturating_add(
                    images.iter().fold(0usize, |acc, img| acc.saturating_add(img.identity.len()).saturating_add(img.detail.len()).saturating_add(48)),
                );
                if chain_bytes.saturating_add(base_bytes) > MAX_SIGNATURE_CACHE_BYTES {
                    cacheable = false;
                    new_steps.clear();
                    continue;
                }
                let media_texts = media_part_texts(self.meter, &msg.message);
                let step_bytes = base_bytes.saturating_add(media_texts.iter().fold(0usize, |acc, t| acc.saturating_add(t.len()).saturating_add(24)));
                if chain_bytes.saturating_add(step_bytes) > MAX_SIGNATURE_CACHE_BYTES {
                    cacheable = false;
                    new_steps.clear();
                    continue;
                }
                chain_bytes = chain_bytes.saturating_add(step_bytes);
                let step = CachedStep {
                    key: CachedMessageKey::from_message(&msg.message),
                    media_part_texts: media_texts,
                    images,
                    approx_bytes: step_bytes,
                    exact_state: OnceLock::new(),
                    shape_state: OnceLock::new(),
                };
                let _ = step.state(kind).set(hash.clone());
                new_steps.push(Arc::new(step));
            }
        }
        let digest = finish_sha256_hex(hash);

        if cacheable {
            let mut cache = SIGNATURE_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            insert_signature_chain(
                &mut cache,
                CachedChain { replay_owner: self.meter.replay_owner.clone(), steps: new_steps, approx_bytes: chain_bytes },
                matched,
                MAX_CACHED_SIGNATURE_CHAINS,
                MAX_SIGNATURE_CACHE_BYTES,
            );
        }

        digest
    }

    /// The signature of `messages` as they are, images included.
    pub fn exact(&self, messages: &[AgentMessage]) -> String {
        self.sign_cached(messages, SignatureKind::Exact)
    }

    /// The signature that survives the disk round trip: media reduced to a count, whitespace
    /// collapsed.
    pub fn shape(&self, messages: &[AgentMessage]) -> String {
        self.sign_cached(messages, SignatureKind::Shape)
    }
}

impl TranscriptSigner<'_> {
    /// `contextUsageSnapshotTail`: the last message's role and `uuid || id || toolCallId`. An
    /// agent message carries no `uuid` or `id`; they are read from the row the store holds for
    /// it, and a message with no stored row has none.
    fn snapshot_tail(&self, messages: &[AgentMessage]) -> (&'static str, String) {
        messages.last().map_or(("", String::new()), |m| {
            let row = self.rows.row(m);
            let id = or(or(row.get("uuid"), row.get("id")), row.get("toolCallId"));
            (role_name(m.role()), string_or_empty(id))
        })
    }
}

// --- The usage snapshot -----------------------------------------------------

/// The options of `recordContextUsageSnapshot`.
pub struct UsageSnapshotArgs<'a> {
    /// `usedTokens` (NaN when the caller had none).
    pub used_tokens: f64,
    /// The provider's tokens per estimated token before the compaction ([`provider_token_ratio`]): `usedTokens` is
    /// also recorded in them, to be shown, where there was such a reading.
    pub shown_ratio: Option<f64>,
    /// `messageTokensEst`: absent or null reads as 0, as `Number(null)` does; a value that is
    /// not a number is replaced by the messages' estimate.
    pub message_tokens_est: Option<f64>,
    pub source: &'a str,
    /// `updatedAt`; absent, 0 or NaN is `now`.
    pub updated_at: Option<f64>,
    /// `Date.now()`.
    pub now: f64,
}

/// `recordContextUsageSnapshot(session, policy, {...})`: `None` when it records nothing.
pub fn record_context_usage_snapshot(
    header: &Header,
    policy: &Header,
    messages: &[AgentMessage],
    signer: &TranscriptSigner<'_>,
    args: &UsageSnapshotArgs<'_>,
) -> Option<HeaderPatch> {
    let used = args.used_tokens;
    if !used.is_finite() || used < 0.0 {
        return None;
    }
    let estimate = match args.message_tokens_est {
        None => 0.0,
        Some(n) if n.is_finite() => round(n).max(0.0),
        Some(_) => signer.meter.messages(messages) as f64,
    };
    let (tail_role, tail_id) = signer.snapshot_tail(messages);
    let limit = positive_int(or(policy.get("triggerTokens"), policy.get("boundaryTokens")));
    let updated_at = args.updated_at.filter(|u| *u != 0.0 && !u.is_nan()).unwrap_or(args.now);
    let mut snapshot = json!({
        "version": CONTEXT_USAGE_SNAPSHOT_VERSION,
        "source": if args.source.is_empty() { "estimated" } else { args.source },
        "usedTokens": num(round(used).max(0.0)),
        "limitTokens": int_or_null(limit),
        "messageTokensEst": num(estimate),
        "messageCount": messages.len(),
        "messagesSignature": signer.exact(messages),
        "tailRole": tail_role,
        "tailId": tail_id,
        "usageMetricsTurnId": string_or_empty(header.get("usageMetricsTurnId")),
        "usageMetricsEpoch": num(number_or_zero(header.get("usageMetricsEpoch"))),
        "toolSchemaSignature": or_null(policy.get("toolSchemaSignature")),
        "provider": or_null(or(header.get("provider"), policy.get("provider"))),
        "model": or_null(header.get("model")),
        "contextWindow": int_or_null(positive_int(or(policy.get("contextWindow"), header.get("contextWindow")))),
        "boundaryTokens": int_or_null(positive_int(policy.get("boundaryTokens"))),
        "triggerTokens": int_or_null(limit),
        "updatedAt": num(round(updated_at).max(0.0)),
    });
    if let Some(ratio) = args.shown_ratio {
        snapshot["shownTokens"] = num(round(used * ratio).max(0.0));
    }
    let mut patch = HeaderPatch::default();
    patch.put("contextUsageSnapshot", snapshot);
    Some(patch)
}

/// `invalidateContextUsageSnapshot`.
pub fn invalidate_context_usage_snapshot() -> HeaderPatch {
    let mut patch = HeaderPatch::default();
    patch.remove("contextUsageSnapshot");
    patch
}

// --- The provider baseline ----------------------------------------------------

/// `providerPressureTokens`: what the provider billed for the prompt and its reply.
/// `input_excludes_cache` is the provider's usage convention (`providerInputExcludesCache`).
fn provider_pressure_tokens(usage: &Value, input_excludes_cache: bool) -> f64 {
    if !usage.is_object() && !usage.is_array() {
        return 0.0;
    }
    let field = |name: &str| usage.get(name);
    let non_negative = |name: &str| number_or_zero(field(name)).max(0.0);
    let context_input = non_negative("contextInputTokens");
    let input = if context_input != 0.0 { context_input } else { non_negative("inputTokens") };
    let cached_read = non_negative("cachedTokens");
    let cache_write = non_negative("cacheWriteTokens");
    let explicit_prompt = if context_input != 0.0 { context_input } else { non_negative("promptTokens") };
    let normalized_prompt = if input_excludes_cache { input + cached_read + cache_write } else { input };
    // A record whose counts are no one prompt's (`context_size` decided it, and the record says so) anchors nothing by
    // them: the measured occupancy is its reading.
    let prompt_known = field("contextPromptKnown") != Some(&Value::Bool(false));
    let prompt = if prompt_known { explicit_prompt.max(normalized_prompt) } else { 0.0 };
    let output = non_negative("outputTokens");
    if prompt <= 0.0 {
        // A provider that reports checkpoint occupancy (prompt and response together).
        let occupancy = number(field("contextTokens"));
        if occupancy.is_finite() && occupancy > 0.0 {
            return round(occupancy);
        }
    }
    // Neither a prompt nor an occupancy: the reply alone is the size of nothing, and no baseline is taken.
    if !prompt_known {
        return 0.0;
    }
    round(prompt + output).max(0.0)
}

/// How a baseline is taken.
pub struct BaselineArgs<'a> {
    /// `'request'` when the usage arrived before the reply was appended, else complete.
    pub boundary: &'a str,
    /// The tools the request carried, with the provider-native prefix the run host exposed.
    pub send_tools: RequestTools<'a>,
    /// `providerInputExcludesCache(session.provider)`.
    pub input_excludes_cache: bool,
    /// `providerTokenCalibration(session.provider)`.
    pub token_calibration: f64,
    /// `Date.now()`.
    pub now: f64,
}

/// `recordProviderContextBaseline(session, messages, usage, {...})`: `None` when the usage
/// carries no reading.
pub fn record_provider_context_baseline(
    header: &Header,
    messages: &[AgentMessage],
    usage: &Value,
    signer: &TranscriptSigner<'_>,
    args: &BaselineArgs<'_>,
) -> Option<HeaderPatch> {
    let tokens = provider_pressure_tokens(usage, args.input_excludes_cache);
    if tokens == 0.0 {
        return None;
    }
    let mut patch = HeaderPatch::default();
    patch.remove("contextUsageSnapshot");
    patch.put("contextPressureBaselineTokens", num(tokens));
    patch.put("contextPressureBaselineOutputTokens", num(rounded_count(usage.get("outputTokens"))));
    patch.put("contextPressureBaselineMessageCount", messages.len().into());
    patch.put("contextPressureBaselinePrefixSignature", signer.exact(messages).into());
    patch.put("contextPressureBaselineShapeSignature", signer.shape(messages).into());
    patch.put("contextPressureBaselineProvider", or_null(header.get("provider")));
    patch.put("contextPressureBaselineModel", or_null(header.get("model")));
    patch.put("contextPressureBaselineToolSignature", tool_schema_signature(&args.send_tools).into());
    let reserve = estimate_request_reserve_tokens(&args.send_tools) as f64 * args.token_calibration;
    patch.put("contextPressureBaselineRequestReserveTokens", num(round(reserve).max(0.0)));
    patch.put("contextPressureBaselineBoundary", if args.boundary == "request" { "request" } else { "complete" }.into());
    patch.put("contextPressureBaselineUpdatedAt", num(args.now));
    patch.put("lastContextTokensStaleAfterCompact", false.into());
    patch.put("contextPressureBaselineSource", "provider".into());
    patch.remove("contextPressureUnanchoredAfterRestart");
    patch.remove("contextPressureUnanchoredReason");
    Some(patch)
}

/// `invalidateProviderContextBaseline`: a changed transcript cannot reuse usage measured
/// against its old prefix.
pub fn invalidate_provider_context_baseline() -> HeaderPatch {
    let mut patch = HeaderPatch::default();
    for key in [
        "contextPressureBaselineTokens",
        "contextPressureBaselineOutputTokens",
        "contextPressureBaselineMessageCount",
        "contextPressureBaselineBoundary",
        "contextPressureBaselinePrefixSignature",
        "contextPressureBaselineShapeSignature",
        "contextPressureBaselineProvider",
        "contextPressureBaselineModel",
        "contextPressureBaselineToolSignature",
        "contextPressureBaselineRequestReserveTokens",
        "contextPressureBaselineUpdatedAt",
        "contextPressureBaselineSource",
    ] {
        patch.put(key, Value::Null);
    }
    patch.put("lastContextTokensStaleAfterCompact", true.into());
    patch.remove("contextPressureUnanchoredAfterRestart");
    patch.remove("contextPressureUnanchoredReason");
    patch
}

// --- The checkpoint restore -------------------------------------------------

/// `nonNegativeCount`.
fn non_negative_count(value: Option<&Value>) -> Option<usize> {
    match value {
        None | Some(Value::Null) => return None,
        Some(Value::String(s)) if s.is_empty() => return None,
        _ => {}
    }
    let n = number(value);
    (n.fract() == 0.0 && n.is_finite() && n >= 0.0).then_some(n as usize)
}

/// `checkpointContextSliceMatches`.
fn slice_matches<M, E>(messages: &[M], state: &Value, exact: &dyn Fn(&[M]) -> Result<String, E>) -> Result<bool, E> {
    let (Some(committed), Some(turn)) = (non_negative_count(state.get("committedPrefixCount")), non_negative_count(state.get("turnMessageCount"))) else {
        return Ok(false);
    };
    if committed + turn > messages.len() {
        return Ok(false);
    }
    if exact(&messages[..committed])? != string_or_empty(state.get("committedPrefixSignature")) {
        return Ok(false);
    }
    Ok(exact(&messages[committed..committed + turn])? == string_or_empty(state.get("turnPrefixSignature")))
}

/// `legacyProviderBaselineMatches`.
fn legacy_baseline_matches<M, E>(header: &Header, messages: &[M], exact: &dyn Fn(&[M]) -> Result<String, E>) -> Result<bool, E> {
    match non_negative_count(header.get("contextPressureBaselineMessageCount")) {
        Some(count) if count <= messages.len() => Ok(string_or_empty(header.get("contextPressureBaselinePrefixSignature")) == exact(&messages[..count])?),
        _ => Ok(false),
    }
}

/// `markUnanchoredContext`: a retained reading that no longer describes the transcript.
pub fn mark_unanchored_context(header: &Header) -> Option<HeaderPatch> {
    let snapshot_used = header.get("contextUsageSnapshot").and_then(|s| s.get("usedTokens"));
    let retained = [header.get("contextPressureBaselineTokens"), snapshot_used, header.get("lastContextTokens")]
        .into_iter()
        .map(number_or_zero)
        .find(|n| *n != 0.0)
        .unwrap_or(0.0);
    if retained <= 0.0 {
        return None;
    }
    let mut patch = HeaderPatch::default();
    patch.put("contextPressureUnanchoredAfterRestart", true.into());
    patch.put("contextPressureUnanchoredReason", "checkpoint_context_mismatch".into());
    Some(patch)
}

/// The outcome of `restoreTurnCheckpointContextState`.
#[derive(Clone, Debug, PartialEq)]
pub struct Restored {
    /// Whether the session's pressure reading is anchored to its transcript.
    pub anchored: bool,
    pub patch: HeaderPatch,
}

/// `restoreTurnCheckpointContextState(session, checkpoint)`: rebuilds the provider baseline
/// from the journal's `contextState`. `now` is `Date.now()`.
pub fn restore_turn_checkpoint_context_state(
    header: &Header,
    messages: &[AgentMessage],
    checkpoint: &Value,
    signer: &TranscriptSigner<'_>,
    now: f64,
) -> Restored {
    match restore_with(header, messages, checkpoint, &|slice| Ok::<_, std::convert::Infallible>(signer.exact(slice)), now) {
        Ok(restored) => restored,
        Err(never) => match never {},
    }
}

/// The restore over any message form: `exact` signs a slice of `messages` the way
/// `contextMessagesSignature` does.
fn restore_with<M, E>(header: &Header, messages: &[M], checkpoint: &Value, exact: &dyn Fn(&[M]) -> Result<String, E>, now: f64) -> Result<Restored, E> {
    let Some(state) = usable_context_state(header, messages, checkpoint, exact)? else {
        if legacy_baseline_matches(header, messages, exact)? {
            let mut patch = HeaderPatch::default();
            patch.remove("contextPressureUnanchoredAfterRestart");
            patch.remove("contextPressureUnanchoredReason");
            return Ok(Restored { anchored: true, patch });
        }
        return Ok(Restored { anchored: false, patch: mark_unanchored_context(header).unwrap_or_default() });
    };
    let count = non_negative_count(state.get("committedPrefixCount")).unwrap_or(0) + non_negative_count(state.get("turnMessageCount")).unwrap_or(0);
    let prefix_signature = exact(&messages[..count])?;
    Ok(Restored { anchored: true, patch: baseline_patch(header, state, count, prefix_signature, now) })
}

fn usable_context_state<'a, M, E>(
    header: &Header,
    messages: &[M],
    checkpoint: &'a Value,
    exact: &dyn Fn(&[M]) -> Result<String, E>,
) -> Result<Option<&'a Value>, E> {
    let state = checkpoint.get("contextState").filter(|s| truthy(Some(s)));
    let raw_used = number(state.and_then(|s| s.get("usedTokens")));
    let Some(s) = state else {
        return Ok(None);
    };
    let usable = s.get("version").and_then(Value::as_u64) == Some(TURN_CONTEXT_STATE_VERSION)
        && raw_used.is_finite()
        && raw_used >= 0.0
        && string_or_empty(s.get("provider")) == string_or_empty(header.get("provider"))
        && string_or_empty(s.get("model")) == string_or_empty(header.get("model"))
        && slice_matches(messages, s, exact)?;
    Ok(usable.then_some(s))
}

fn baseline_patch(header: &Header, state: &Value, count: usize, prefix_signature: String, now: f64) -> HeaderPatch {
    let raw_used = number(state.get("usedTokens"));
    let used = round(raw_used).max(0.0);
    let output = rounded_count(state.get("outputTokens"));
    let updated_at = round(if number_or_zero(state.get("updatedAt")) != 0.0 { number_or_zero(state.get("updatedAt")) } else { now }).max(0.0);
    let post_compact = state.get("kind").and_then(Value::as_str) == Some("post_compact");

    let mut patch = HeaderPatch::default();
    patch.put("contextPressureBaselineTokens", num(used));
    patch.put("contextPressureBaselineOutputTokens", num(output));
    patch.put("contextPressureBaselineMessageCount", count.into());
    patch.put("contextPressureBaselinePrefixSignature", prefix_signature.clone().into());
    patch.put("contextPressureBaselineProvider", or_null(header.get("provider")));
    patch.put("contextPressureBaselineModel", or_null(header.get("model")));
    patch.put("contextPressureBaselineToolSignature", or_null(state.get("toolSchemaSignature")));
    patch.put("contextPressureBaselineRequestReserveTokens", num(rounded_count(state.get("requestReserveTokens"))));
    let request = state.get("boundary").and_then(Value::as_str) == Some("request");
    patch.put("contextPressureBaselineBoundary", if request { "request" } else { "complete" }.into());
    patch.put("contextPressureBaselineUpdatedAt", num(updated_at));
    patch.put("contextPressureBaselineSource", if post_compact { "checkpoint_post_compact" } else { "checkpoint_provider" }.into());
    let input = number(state.get("inputTokens"));
    let last_context_tokens = if post_compact {
        0.0
    } else if input > 0.0 {
        input
    } else {
        (used - output).max(0.0)
    };
    patch.put("lastContextTokens", num(last_context_tokens));
    patch.put("lastContextTokensUpdatedAt", num(updated_at));
    // Usable by compaction; its source tells it from a measured prompt in the display lane.
    patch.put("lastContextTokensStaleAfterCompact", false.into());
    if let Some(snapshot) = state.get("usageSnapshot").filter(|s| truthy(Some(s)))
        && post_compact
    {
        let mut restored = snapshot.as_object().cloned().unwrap_or_default();
        restored.insert("usedTokens".into(), num(used));
        restored.insert("messageCount".into(), count.into());
        restored.insert("messagesSignature".into(), prefix_signature.into());
        patch.put("contextUsageSnapshot", Value::Object(restored));
        if truthy(snapshot.get("usageMetricsTurnId")) {
            patch.put("usageMetricsTurnId", snapshot["usageMetricsTurnId"].clone());
        }
        let epoch = number(snapshot.get("usageMetricsEpoch"));
        if epoch.is_finite() {
            patch.put("usageMetricsEpoch", num(epoch));
        }
    }
    if let Some(saved) = state.get("compaction").and_then(Value::as_object) {
        let mut merged = header.get("compaction").and_then(Value::as_object).cloned().unwrap_or_default();
        for (key, value) in saved {
            merged.insert(key.clone(), value.clone());
        }
        patch.put("compaction", Value::Object(merged));
    }
    patch.remove("contextPressureUnanchoredAfterRestart");
    patch.remove("contextPressureUnanchoredReason");
    patch
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compact::estimate::MediaMeter;
    use crate::compact::estimate::PartMeter;
    use crate::message::ToolKind;

    struct NoMedia;
    impl MediaMeter for NoMedia {
        fn part(&self, _: &ContentPart) -> PartMeter {
            PartMeter { text: String::new(), tokens: 0 }
        }
    }

    struct NoImages;
    impl ImageIdentities for NoImages {
        fn images(&self, _: &AgentMessage) -> Vec<ImageDescriptor> {
            Vec::new()
        }
    }

    fn fresh_exact(signer: &TranscriptSigner<'_>, messages: &[AgentMessage]) -> String {
        digest_identities(messages.iter().map(|m| {
            let images = signer.images.images(m);
            let allowance: u64 = images.iter().map(ImageDescriptor::signed_allowance).sum();
            Value::Array(vec![
                Value::from(role_name(m.role())),
                Value::from(m.tool_call_id().unwrap_or_default()),
                Value::String(signer.meter.estimate_text(m)),
                Value::from(allowance),
                Value::Array(images.iter().map(ImageDescriptor::json).collect()),
            ])
        }))
    }

    fn fresh_shape(signer: &TranscriptSigner<'_>, messages: &[AgentMessage]) -> String {
        digest_identities(messages.iter().map(|m| {
            let (text, placeholders) = shape_text(&signer.meter.estimate_text(m));
            Value::Array(vec![
                Value::from(role_name(m.role())),
                Value::from(m.tool_call_id().unwrap_or_default()),
                Value::String(text),
                Value::from(signer.images.images(m).len() as u64 + placeholders),
            ])
        }))
    }

    struct NoRows;
    impl MessageRows for NoRows {
        fn row(&self, _message: &AgentMessage) -> Value {
            Value::Null
        }
    }

    #[test]
    fn incremental_signer_matches_fresh_hash_and_invalidates_on_edits() {
        let owner = ProviderId::from("anthropic");
        let media = NoMedia;
        let images = NoImages;
        let rows = NoRows;
        let meter = MessageMeter { media: &media, replay_owner: &owner };
        let signer = TranscriptSigner { meter: &meter, images: &images, rows: &rows };

        let mut msgs = vec![AgentMessage::user("first prompt")];
        assert_eq!(signer.exact(&msgs), fresh_exact(&signer, &msgs));
        assert_eq!(signer.shape(&msgs), fresh_shape(&signer, &msgs));

        msgs.push(AgentMessage::assistant(
            "checking",
            vec![ToolCall { id: "c1".into(), name: "read".into(), arguments: json!({"path": "a.rs"}), native_type: None }],
        ));
        msgs.push(AgentMessage::tool_text("c1", "line 1\n   line 2", ToolKind::Normal));
        let before_exact = signer.exact(&msgs);
        let before_shape = signer.shape(&msgs);
        assert_eq!(before_exact, fresh_exact(&signer, &msgs));
        assert_eq!(before_shape, fresh_shape(&signer, &msgs));

        msgs.push(AgentMessage::user("follow up"));
        assert_eq!(signer.exact(&msgs), fresh_exact(&signer, &msgs));
        assert_eq!(signer.shape(&msgs), fresh_shape(&signer, &msgs));

        // Mutate an earlier message in place and verify cache invalidation.
        msgs[1].message.tool_calls[0].arguments = json!({"path": "b.rs"});
        let after_exact = signer.exact(&msgs);
        let after_shape = signer.shape(&msgs);
        assert_eq!(after_exact, fresh_exact(&signer, &msgs));
        assert_eq!(after_shape, fresh_shape(&signer, &msgs));
        assert_ne!(after_exact, before_exact);
        assert_ne!(after_shape, before_shape);
    }

    #[test]
    fn reordered_json_keys_invalidate_signer_cache_and_match_fresh_digest() {
        let owner = ProviderId::from("anthropic");
        let media = NoMedia;
        let images = NoImages;
        let rows = NoRows;
        let meter = MessageMeter { media: &media, replay_owner: &owner };
        let signer = TranscriptSigner { meter: &meter, images: &images, rows: &rows };

        let mut args_ab = Map::new();
        args_ab.insert("alpha".into(), json!(1));
        args_ab.insert("beta".into(), json!(2));
        let mut args_ba = Map::new();
        args_ba.insert("beta".into(), json!(2));
        args_ba.insert("alpha".into(), json!(1));
        let val_ab = Value::Object(args_ab);
        let val_ba = Value::Object(args_ba);
        assert_eq!(val_ab, val_ba, "serde_json::Value::PartialEq ignores object key order");

        let mut msgs = vec![
            AgentMessage::user("order-test"),
            AgentMessage::assistant("call", vec![ToolCall { id: "c1".into(), name: "read".into(), arguments: val_ab, native_type: None }]),
        ];
        let exact_ab = signer.exact(&msgs);
        let shape_ab = signer.shape(&msgs);
        assert_eq!(exact_ab, fresh_exact(&signer, &msgs));
        assert_eq!(shape_ab, fresh_shape(&signer, &msgs));

        msgs[1].message.tool_calls[0].arguments = val_ba;
        let exact_ba = signer.exact(&msgs);
        let shape_ba = signer.shape(&msgs);
        assert_eq!(exact_ba, fresh_exact(&signer, &msgs));
        assert_eq!(shape_ba, fresh_shape(&signer, &msgs));
        assert_ne!(exact_ab, exact_ba, "reordered JSON keys must produce a distinct exact signature");
        assert_ne!(shape_ab, shape_ba, "reordered JSON keys must produce a distinct shape signature");
    }

    #[test]
    fn signature_cache_enforces_byte_budget_and_skips_oversized_chains() {
        let owner = ProviderId::from("anthropic");
        let make_chain = |label: &str, approx_bytes: usize| {
            let msg = AgentMessage::user(label);
            let step = Arc::new(CachedStep {
                key: CachedMessageKey::from_message(&msg.message),
                media_part_texts: Vec::new(),
                images: Vec::new(),
                approx_bytes,
                exact_state: OnceLock::new(),
                shape_state: OnceLock::new(),
            });
            CachedChain { replay_owner: owner.clone(), steps: vec![step], approx_bytes }
        };

        let mut cache = VecDeque::new();
        // Oversized chain is never retained.
        insert_signature_chain(&mut cache, make_chain("too-big", 1_500), 0, 8, 1_000);
        assert!(cache.is_empty());

        insert_signature_chain(&mut cache, make_chain("c1", 400), 0, 8, 1_000);
        insert_signature_chain(&mut cache, make_chain("c2", 400), 0, 8, 1_000);
        assert_eq!(cache.len(), 2);

        // Inserting a third 400-byte chain evicts the oldest so total bytes stay <= 1000.
        insert_signature_chain(&mut cache, make_chain("c3", 400), 0, 8, 1_000);
        assert_eq!(cache.len(), 2);
        let total: usize = cache.iter().map(|c| c.approx_bytes).sum();
        assert!(total <= 1_000, "retained bytes {total} exceeded budget");
        assert_eq!(cache[0].steps[0].key.content, Content::Text("c3".into()));
        assert_eq!(cache[1].steps[0].key.content, Content::Text("c2".into()));
    }
}
