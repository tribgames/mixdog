//! Both ends of the model proxy over `mixdog_app_protocol::v2::model_proxy`: the wire conversions,
//! [`ProxyRunner`] (the PC end) and [`remote_send`] / [`ProxyListing`] (the server end).
//! Retries belong to the PC's broker; the server end never retries a proxied send.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use mixdog_ai::admission::{AdmissionRequest, LaneKey, process_lane_settings};
use mixdog_ai::broker::{AttemptSink, ModelBroker, ModelProxyTransport, ProxyError, SendError, SendRequest};
use mixdog_ai::registry::providers::ProviderRegistry;
use mixdog_ai::service::model_proxy::{redacted_text, without_attachment_references};
use mixdog_ai::service::model_proxy_inline::{AttachmentReader, MODEL_PROXY_INLINE_MAX_BYTES, ReadError, inline_attachments};
use mixdog_app_protocol::v2::model_proxy as w;
use mixdog_core_api::ClientEpoch;
use mixdog_core_api::domain::cache_tail::{
    Admission, Claim, Cold, ColdRequest, Counters, Digest, Marker, Permit, Purpose, Resolution, TailGate, TailGateHandle, TailRefusal, TailRoute, Verdict,
    WireManifest, Zone,
};
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::media_input::{MediaInputs, MediaWire};
use mixdog_core_api::domain::provider as p;
use mixdog_core_api::ids::{ThreadId, TurnId};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

const MAX_ERROR_TEXT: usize = 16 * 1024;
/// A stage or exclusion detail string (model-proxy-host.ts `scalarDetail`: `redactedText(entry, 2_000)`).
const MAX_DETAIL_TEXT: usize = 2_000;

/// A wire request that cannot be run.
#[derive(Debug, PartialEq)]
pub struct Invalid(pub String);

fn replay_out(r: &p::ProviderReplay) -> w::ProxyReplay {
    w::ProxyReplay { owner: r.owner.to_string(), items: r.items.clone() }
}

fn tool_call_out(c: &p::ToolCall) -> w::ProxyToolCall {
    w::ProxyToolCall { id: c.id.clone(), name: c.name.clone(), arguments: c.arguments.clone(), native_type: c.native_type.clone() }
}

fn tool_call_in(c: w::ProxyToolCall) -> p::ToolCall {
    p::ToolCall { id: c.id, name: c.name, arguments: c.arguments, native_type: c.native_type }
}

fn progress_out(kind: p::ProgressKind) -> w::ProxyProgress {
    match kind {
        p::ProgressKind::Semantic => w::ProxyProgress::Semantic,
        p::ProgressKind::Reasoning => w::ProxyProgress::Reasoning,
        p::ProgressKind::Text => w::ProxyProgress::Text,
        p::ProgressKind::Tool => w::ProxyProgress::Tool,
    }
}

fn progress_in(kind: w::ProxyProgress) -> p::ProgressKind {
    match kind {
        w::ProxyProgress::Semantic => p::ProgressKind::Semantic,
        w::ProxyProgress::Reasoning => p::ProgressKind::Reasoning,
        w::ProxyProgress::Text => p::ProgressKind::Text,
        w::ProxyProgress::Tool => p::ProgressKind::Tool,
    }
}

fn phase_out(ph: p::Phase) -> w::ProxyPhase {
    match ph {
        p::Phase::Commentary => w::ProxyPhase::Commentary,
        p::Phase::FinalAnswer => w::ProxyPhase::FinalAnswer,
    }
}

fn phase_in(ph: w::ProxyPhase) -> p::Phase {
    match ph {
        w::ProxyPhase::Commentary => p::Phase::Commentary,
        w::ProxyPhase::FinalAnswer => p::Phase::FinalAnswer,
    }
}

fn part_out(part: &p::ContentPart) -> w::ProxyPart {
    match part {
        p::ContentPart::Text(text, fields) => w::ProxyPart::Text {
            text: text.clone(),
            cache_control: fields.as_ref().and_then(|fields| fields.get("cache_control")).filter(|marker| marker.is_object()).cloned(),
        },
        p::ContentPart::Image(source) => w::ProxyPart::Image {
            source: match source {
                p::ImageSource::Base64 { data, mime_type, .. } => w::ProxyImage::Base64 { data: data.clone(), mime_type: mime_type.clone() },
                p::ImageSource::Url(url) => w::ProxyImage::Url { url: url.clone() },
                p::ImageSource::FileId(id) => w::ProxyImage::FileId { id: id.clone() },
            },
        },
        p::ContentPart::File { source, mime_type, filename, .. } => w::ProxyPart::File {
            source: match source {
                p::BinarySource::Base64(data) => w::ProxyBinary::Base64 { data: data.clone() },
                // A reference past the sender's inline budget (or unreadable) stays a reference.
                p::BinarySource::AttachmentRef(_) => w::ProxyBinary::Unavailable,
            },
            mime_type: mime_type.clone(),
            filename: filename.clone(),
        },
        p::ContentPart::Document { source, title } => w::ProxyPart::Document {
            source: match source {
                p::DocumentSource::Base64 { media_type, data } => w::ProxyDocument::Base64 { media_type: media_type.clone(), data: data.clone() },
                p::DocumentSource::Text { media_type, data } => w::ProxyDocument::Text { media_type: media_type.clone(), data: data.clone() },
                p::DocumentSource::Content(content) => w::ProxyDocument::Content { content: content.clone() },
            },
            title: title.clone(),
        },
    }
}

fn message_out(m: &p::Message) -> w::ProxyMessage {
    w::ProxyMessage {
        role: match m.role {
            p::Role::System => w::ProxyRole::System,
            p::Role::User => w::ProxyRole::User,
            p::Role::Assistant => w::ProxyRole::Assistant,
            p::Role::Tool => w::ProxyRole::Tool,
            p::Role::Developer => w::ProxyRole::Developer,
        },
        content: match &m.content {
            p::Content::Text(t) => w::ProxyContent::Text(t.to_string()),
            p::Content::Parts(parts) => w::ProxyContent::Parts(parts.iter().map(part_out).collect()),
        },
        cache_tier: m.cache_tier.map(|t| match t {
            p::CacheTier::Tier3 => w::ProxyCacheTier::Tier3,
            p::CacheTier::Env => w::ProxyCacheTier::Env,
        }),
        tool_calls: m.tool_calls.iter().map(tool_call_out).collect(),
        tool_call_id: m.tool_call_id.clone(),
        is_error: m.is_error,
        phase: m.phase.map(phase_out),
        thinking_blocks: m.thinking_blocks.clone(),
        assistant_blocks: m.assistant_blocks.clone(),
        native_tool_search: m.native_tool_search.clone(),
        source: m.source.map(|s| match s {
            p::MessageSource::Steering => w::ProxyMessageSource::Steering,
            // The alias a peer that predates `prompt` reads; one that knows the field reads the prompt back from it.
            p::MessageSource::Prompt => w::ProxyMessageSource::Steering,
            p::MessageSource::StreamCutRecovery => w::ProxyMessageSource::StreamCutRecovery,
            p::MessageSource::TailReminder => w::ProxyMessageSource::TailReminder,
        }),
        turn_reminder: m.turn_reminder.clone(),
        provider_replay: m.provider_replay().iter().map(|replay| replay_out(replay)).collect(),
        account_routing: m.account_routing.as_ref().map(|r| w::ProxyAccountRouting {
            provider: r.provider.clone(),
            account_id: r.account_id.clone(),
            session_account_id: r.session_account_id.clone(),
        }),
        prompt: m.source == Some(p::MessageSource::Prompt),
        sent_request_tail: m.sent_request_tail,
        typed: m.typed,
    }
}

fn options_out(o: &p::RequestOptions) -> w::ProxyOptions {
    w::ProxyOptions {
        session_id: o.session_id.clone(),
        effort: o.effort.clone(),
        max_output_tokens_override: o.max_output_tokens_override,
        max_output_tokens_at_most: o.max_output_tokens_at_most,
        may_end_empty: o.may_end_empty,
        fast: o.fast,
        tool_choice: o.tool_choice.clone(),
        verbosity: o.verbosity.clone(),
        request_kind: o.request_kind.clone(),
        iteration: o.iteration,
        prompt_cache_key: o.prompt_cache_key.clone(),
        prompt_cache_scope: o.prompt_cache_scope.clone(),
        xai_responses_cache_scope: o.xai_responses_cache_scope.clone(),
        xai_api_mode: o.xai_api_mode.clone(),
        xai_responses_transport: o.xai_responses_transport.clone(),
        model_parameters: o.model_parameters.clone(),
        thread: o.thread.as_ref().map(|t| w::ProxyThread { id: t.id.to_string(), window: t.window, turn: t.turn.as_ref().map(ToString::to_string) }),
        parent_session_id: o.parent_session_id.clone(),
        parallel_tool_calls: o.parallel_tool_calls,
        temperature: o.temperature.map(p::Temperature::get),
        effort_projection: o.effort_projection.as_ref().map(|e| w::ProxyEffortProjection {
            initial_effort: e.initial_effort.clone(),
            updates: e.updates.iter().map(|(i, v)| (u32::try_from(*i).unwrap_or(u32::MAX), v.clone())).collect(),
        }),
        hosted_tools: o
            .hosted_tools
            .iter()
            .map(|p::HostedTool::WebSearch(s)| w::ProxyHostedTool::WebSearch {
                tool_type: s.tool_type.clone(),
                allowed_domains: s.allowed_domains.clone(),
                user_location: s.user_location.as_ref().map(|l| w::ProxyLocation {
                    country: l.country.clone(),
                    region: l.region.clone(),
                    city: l.city.clone(),
                    timezone: l.timezone.clone(),
                }),
                max_uses: s.max_uses,
                context_size: s.context_size.clone(),
                include_sources: s.include_sources,
            })
            .collect(),
        shared_cache_prefix_count: o.shared_cache_prefix_count.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
        provider_state: o.provider_state.as_ref().map(p::ProviderState::to_json),
        forked_transport_scope: o.transport_scope.is_some(),
        account_pin: o.account_pin.clone(),
    }
}

pub fn request_out(r: &p::ModelRequest) -> w::ProxyRequest {
    w::ProxyRequest {
        model: r.model.clone(),
        messages: r.messages.iter().map(message_out).collect(),
        tools: r
            .tools
            .iter()
            .map(|t| w::ProxyTool {
                name: t.name.clone(),
                description: t.description.clone(),
                input_schema: t.input_schema.clone(),
                defer_loading: t.defer_loading,
            })
            .collect(),
        options: options_out(&r.options),
    }
}

/// `[attachment unavailable: <name>]`, the text a stored attachment missing here lowers to
/// (model-proxy-host.ts `unavailableAttachment`).
fn unavailable_text(filename: Option<&str>, mime_type: &str) -> String {
    let name = filename.map(|f| f.rsplit(['/', '\\']).next().unwrap_or("")).unwrap_or("");
    let label = [name, mime_type, "file"].into_iter().find(|v| !v.is_empty()).unwrap_or("file");
    let label: String = label.chars().map(|c| if c.is_control() || c == ']' { '_' } else { c }).collect();
    format!("[attachment unavailable: {}]", label.chars().take(200).collect::<String>())
}

/// A free-form JSON field with every attachment reference lowered to its "unavailable" text.
fn plain_json(value: Value) -> Result<Value, Invalid> {
    without_attachment_references(&value, 0).map_err(|r| Invalid(r.message))
}

fn part_in(part: w::ProxyPart) -> Result<p::ContentPart, Invalid> {
    Ok(match part {
        w::ProxyPart::Text { text, cache_control } => {
            p::ContentPart::Text(text, cache_control.filter(Value::is_object).map(|marker| [("cache_control".to_owned(), marker)].into_iter().collect()))
        }
        w::ProxyPart::Image { source } => p::ContentPart::Image(match source {
            w::ProxyImage::Base64 { data, mime_type } => p::ImageSource::Base64 { data, mime_type, width: None, height: None },
            w::ProxyImage::Url { url } => p::ImageSource::Url(url),
            w::ProxyImage::FileId { id } => p::ImageSource::FileId(id),
        }),
        w::ProxyPart::File { source: w::ProxyBinary::Unavailable, mime_type, filename } => {
            p::ContentPart::Text(unavailable_text(filename.as_deref(), &mime_type), None)
        }
        w::ProxyPart::File { source: w::ProxyBinary::Base64 { data }, mime_type, filename } => {
            p::ContentPart::File { source: p::BinarySource::Base64(data), mime_type, filename, text: None }
        }
        w::ProxyPart::Document { source, title } => p::ContentPart::Document {
            source: match source {
                w::ProxyDocument::Base64 { media_type, data } => p::DocumentSource::Base64 { media_type, data },
                w::ProxyDocument::Text { media_type, data } => p::DocumentSource::Text { media_type, data },
                w::ProxyDocument::Content { content } => p::DocumentSource::Content(plain_json(content)?),
            },
            title,
        },
    })
}

fn message_in(m: w::ProxyMessage) -> Result<p::Message, Invalid> {
    let content = match m.content {
        w::ProxyContent::Text(t) => p::Content::Text(t.into()),
        w::ProxyContent::Parts(parts) => p::Content::Parts(parts.into_iter().map(part_in).collect::<Result<_, _>>()?),
    };
    let role = match m.role {
        w::ProxyRole::System => p::Role::System,
        w::ProxyRole::User => p::Role::User,
        w::ProxyRole::Assistant => p::Role::Assistant,
        w::ProxyRole::Tool => p::Role::Tool,
        w::ProxyRole::Developer => p::Role::Developer,
    };
    let mut out = p::Message::new(role, content);
    out.cache_tier = m.cache_tier.map(|t| match t {
        w::ProxyCacheTier::Tier3 => p::CacheTier::Tier3,
        w::ProxyCacheTier::Env => p::CacheTier::Env,
    });
    out.tool_calls = m
        .tool_calls
        .into_iter()
        .map(|c| Ok(p::ToolCall { id: c.id, name: c.name, arguments: plain_json(c.arguments)?, native_type: c.native_type }))
        .collect::<Result<_, Invalid>>()?;
    out.tool_call_id = m.tool_call_id;
    out.is_error = m.is_error;
    out.phase = m.phase.map(phase_in);
    out.thinking_blocks = m.thinking_blocks.map(plain_json).transpose()?;
    out.assistant_blocks = m.assistant_blocks.map(plain_json).transpose()?;
    out.native_tool_search = m.native_tool_search.map(plain_json).transpose()?;
    out.source = m.source.map(|s| match s {
        w::ProxyMessageSource::Steering if m.prompt => p::MessageSource::Prompt,
        w::ProxyMessageSource::Steering => p::MessageSource::Steering,
        w::ProxyMessageSource::StreamCutRecovery => p::MessageSource::StreamCutRecovery,
        w::ProxyMessageSource::TailReminder => p::MessageSource::TailReminder,
    });
    out.sent_request_tail = m.sent_request_tail;
    out.typed = m.typed;
    out.turn_reminder = m.turn_reminder;
    out.account_routing =
        m.account_routing.map(|r| p::AccountRouting { provider: r.provider, account_id: r.account_id, session_account_id: r.session_account_id });
    for r in m.provider_replay {
        out.push_replay(p::ProviderReplay { owner: r.owner.as_str().into(), items: plain_json(r.items)? });
    }
    Ok(out)
}

fn options_in(o: w::ProxyOptions) -> Result<p::RequestOptions, Invalid> {
    Ok(p::RequestOptions {
        session_id: o.session_id,
        cwd: None,
        // The connection scope and the model's output ceiling are this PC's to derive.
        transport_scope: None,
        effort: o.effort,
        effort_auto: false,
        model_max_output_tokens: None,
        // The proxy wire does not carry the session's wire pin (Node's `options.session.wireRoute`): this PC's
        // gateway routes the model afresh.
        wire_pin: None,
        account_pin: o.account_pin,
        // No book of the server's session lives on this PC: a session send's owner judges each POST over the call's link
        // (`ProxyRunner::send` sets it), and a plain send goes out as Node 1.4.5 sent it.
        tail_gate: None,
        tail_purpose: Default::default(),
        tail_generation: None,
        tail_unreduced: None,
        max_output_tokens_override: o.max_output_tokens_override,
        max_output_tokens_at_most: o.max_output_tokens_at_most,
        may_end_empty: o.may_end_empty,
        fast: o.fast,
        tool_choice: o.tool_choice,
        verbosity: o.verbosity,
        request_kind: o.request_kind,
        iteration: o.iteration,
        prompt_cache_key: o.prompt_cache_key,
        prompt_cache_scope: o.prompt_cache_scope,
        xai_responses_cache_scope: o.xai_responses_cache_scope,
        xai_api_mode: o.xai_api_mode,
        xai_responses_transport: o.xai_responses_transport,
        model_parameters: o.model_parameters,
        thread: o.thread.map(|t| p::RequestThread {
            id: ThreadId::from(t.id.as_str()),
            window: t.window,
            turn: t.turn.map(|t| TurnId::from(t.as_str())),
            turn_started_at_ms: None,
        }),
        parent_session_id: o.parent_session_id,
        // The proxy wire does not carry it: a remote send keys the cache on its own session.
        cache_session_id: None,
        parallel_tool_calls: o.parallel_tool_calls,
        temperature: match o.temperature {
            None => None,
            Some(t) => Some(p::Temperature::new(t).ok_or_else(|| Invalid(format!("invalid temperature {t}")))?),
        },
        effort_projection: o
            .effort_projection
            .map(|e| p::EffortProjection { initial_effort: e.initial_effort, updates: e.updates.into_iter().map(|(i, v)| (i as usize, v)).collect() }),
        hosted_tools: o
            .hosted_tools
            .into_iter()
            .map(|w::ProxyHostedTool::WebSearch { tool_type, allowed_domains, user_location, max_uses, context_size, include_sources }| {
                p::HostedTool::WebSearch(p::HostedWebSearch {
                    tool_type,
                    allowed_domains,
                    user_location: user_location.map(|l| p::UserLocation { country: l.country, region: l.region, city: l.city, timezone: l.timezone }),
                    max_uses,
                    context_size,
                    include_sources,
                })
            })
            .collect(),
        shared_cache_prefix_count: o.shared_cache_prefix_count.map(|n| n as usize),
        provider_state: match o.provider_state {
            None => None,
            Some(v) => Some(serde_json::from_value(v).map_err(|e| Invalid(format!("invalid providerState: {e}")))?),
        },
        // A group names the loop's own retries on this PC; a remote request carries none.
        send_group: None,
        usage_session_id: None,
        usage_owner_session_id: None,
        usage_task_id: None,
        source_type: None,
        // The remote adapter's exclusions are the remote PC's to record.
        on_tool_excluded: None,
        send_identity: Default::default(),
        // This PC's registry states it on every attempt, from its own listing of the provider that takes the request.
        media_inputs: Default::default(),
        single_attempt: false,
    })
}

pub fn request_in(r: w::ProxyRequest) -> Result<p::ModelRequest, Invalid> {
    Ok(p::ModelRequest {
        model: r.model,
        messages: r.messages.into_iter().map(message_in).collect::<Result<_, _>>()?,
        tools: r
            .tools
            .into_iter()
            .map(|t| p::ToolDefinition {
                name: t.name,
                description: t.description,
                input_schema: t.input_schema,
                defer_loading: t.defer_loading,
                freeform: None,
            })
            .collect(),
        options: options_in(r.options)?,
    })
}

fn usage_out(u: &p::Usage) -> w::ProxyUsage {
    w::ProxyUsage {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cache_read_tokens: u.cache_read_tokens,
        cache_write_tokens: u.cache_write_tokens,
        cache_write_1h_tokens: u.cache_write_1h_tokens,
        reasoning_tokens: u.reasoning_tokens,
        reasoning_incomplete: u.reasoning_incomplete,
        raw: u.raw.clone(),
        cost_ticks: u.cost.map(|c| c.0),
    }
}

fn usage_in(u: w::ProxyUsage) -> p::Usage {
    p::Usage {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cache_read_tokens: u.cache_read_tokens,
        cache_write_tokens: u.cache_write_tokens,
        cache_write_1h_tokens: u.cache_write_1h_tokens,
        reasoning_tokens: u.reasoning_tokens,
        reasoning_incomplete: u.reasoning_incomplete,
        raw: u.raw,
        cost: u.cost_ticks.map(p::UsdTicks),
    }
}

pub fn event_out(e: &p::StreamEvent) -> w::ProxyEvent {
    use p::StreamEvent as E;
    match e {
        E::ItemStart { kind, phase } => w::ProxyEvent::ItemStart {
            item: match kind {
                p::ItemKind::Text => w::ProxyItemKind::Text,
                p::ItemKind::Reasoning => w::ProxyItemKind::Reasoning,
                p::ItemKind::Tool => w::ProxyItemKind::Tool,
            },
            phase: phase.map(phase_out),
        },
        E::TextDelta(text) => w::ProxyEvent::TextDelta { text: text.clone() },
        E::ReasoningDelta(text) => w::ProxyEvent::ReasoningDelta { text: text.clone() },
        E::ProgressDelta(text) => w::ProxyEvent::ProgressDelta { text: text.clone() },
        E::ThinkingTokens(tokens) => w::ProxyEvent::ThinkingTokens { tokens: *tokens },
        E::ReasoningReplay(r) => w::ProxyEvent::ReasoningReplay { replay: replay_out(r) },
        E::ToolCallStart { id, name } => w::ProxyEvent::ToolCallStart { id: id.clone(), name: name.clone() },
        E::ToolCallIdRenamed { from, to } => w::ProxyEvent::ToolCallIdRenamed { from: from.clone(), to: to.clone() },
        E::ToolCallArgsDelta { id, delta } => w::ProxyEvent::ToolCallArgsDelta { id: id.clone(), delta: delta.clone() },
        E::ToolCallDone(call) => w::ProxyEvent::ToolCallDone { call: tool_call_out(call) },
        E::Usage(u) => w::ProxyEvent::Usage { usage: usage_out(u) },
        E::Refusal(text) => w::ProxyEvent::Refusal { text: text.clone() },
        E::Citation(value) => w::ProxyEvent::Citation { value: value.clone() },
        E::ServerToolBlock(value) => w::ProxyEvent::ServerToolBlock { value: value.clone() },
        E::ProviderKeepalive => w::ProxyEvent::ProviderKeepalive,
        E::Progress(kind) => w::ProxyEvent::Progress { kind: progress_out(*kind) },
        // No word of an older peer's protocol: it hears that the model reasons, as it did.
        E::ReasoningHeld(_) | E::ReasoningRedacted => w::ProxyEvent::Progress { kind: progress_out(p::ProgressKind::Reasoning) },
        E::ChunkProgress(kind) => w::ProxyEvent::ChunkProgress { kind: kind.map(progress_out) },
        E::FinalContent(text) => w::ProxyEvent::FinalContent { text: text.clone() },
        E::ReturnedCalls(calls) => w::ProxyEvent::ReturnedCalls { calls: calls.iter().map(tool_call_out).collect() },
        E::ThinkingBlocks(value) => w::ProxyEvent::ThinkingBlocks { value: value.clone() },
        E::ProviderState(state) => w::ProxyEvent::ProviderState { state: state.to_json() },
        E::Notice { message, warn, notice } => {
            w::ProxyEvent::Notice { message: redacted_text(message, MAX_DETAIL_TEXT), warn: *warn, notice: notice.as_ref().map(notice_payload_out) }
        }
        E::ServedModel(model) => w::ProxyEvent::ServedModel { model: model.clone() },
        E::ProviderMetadata(value) => w::ProxyEvent::ProviderMetadata { value: value.clone() },
        E::ResponseId(id) => w::ProxyEvent::ResponseId { id: id.clone() },
        E::AccountRouting(r) => {
            w::ProxyEvent::AccountRouting { provider: r.provider.clone(), account_id: r.account_id.clone(), session_account_id: r.session_account_id.clone() }
        }
        E::AccountStage(p::AccountStage::Switching { message, retry_at }) => {
            w::ProxyEvent::AccountSwitching { message: redacted_text(message, MAX_DETAIL_TEXT), retry_at: *retry_at }
        }
        E::AccountStage(p::AccountStage::Changed { provider, at, .. }) => w::ProxyEvent::AccountChanged { provider: provider.clone(), at: *at },
        E::WireRerouted(route) => w::ProxyEvent::WireRerouted { route: route.clone() },
        E::OutputStarted => w::ProxyEvent::OutputStarted,
        E::ContentSummary { has_thinking, block_types } => w::ProxyEvent::ContentSummary { has_thinking: *has_thinking, block_types: block_types.clone() },
        E::Completed { stop, pricing_model, request_ms } => w::ProxyEvent::Completed {
            pricing_model: pricing_model.clone(),
            request_ms: *request_ms,
            stop: stop.as_ref().map(|s| match s {
                p::StopReason::EndTurn => w::ProxyStop::EndTurn,
                p::StopReason::ToolUse => w::ProxyStop::ToolUse,
                p::StopReason::MaxTokens => w::ProxyStop::MaxTokens,
                p::StopReason::StopSequence => w::ProxyStop::StopSequence,
                p::StopReason::ContentFilter => w::ProxyStop::ContentFilter,
                p::StopReason::Refusal => w::ProxyStop::Refusal,
                p::StopReason::ContinueTurn => w::ProxyStop::ContinueTurn,
                p::StopReason::Other(v) => w::ProxyStop::Other { value: v.clone() },
            }),
        },
    }
}

/// What an incoming event does to the caller's [`AttemptSink`].
#[derive(Debug, PartialEq)]
pub enum Incoming {
    Event(p::StreamEvent),
    /// A tool the PC's adapter left out: for the request's own `on_tool_excluded`.
    Excluded(p::ToolExclusionReport),
    Discard,
    Abandoned(p::Usage, Option<String>),
}

pub fn event_in(e: w::ProxyEvent) -> Result<Incoming, String> {
    use p::StreamEvent as E;
    Ok(Incoming::Event(match e {
        w::ProxyEvent::ItemStart { item, phase } => E::ItemStart {
            kind: match item {
                w::ProxyItemKind::Text => p::ItemKind::Text,
                w::ProxyItemKind::Reasoning => p::ItemKind::Reasoning,
                w::ProxyItemKind::Tool => p::ItemKind::Tool,
            },
            phase: phase.map(phase_in),
        },
        w::ProxyEvent::TextDelta { text } => E::TextDelta(text),
        w::ProxyEvent::ReasoningDelta { text } => E::ReasoningDelta(text),
        w::ProxyEvent::ProgressDelta { text } => E::ProgressDelta(text),
        w::ProxyEvent::ThinkingTokens { tokens } => E::ThinkingTokens(tokens),
        w::ProxyEvent::ReasoningReplay { replay } => E::ReasoningReplay(p::ProviderReplay { owner: replay.owner.as_str().into(), items: replay.items }),
        w::ProxyEvent::ToolCallStart { id, name } => E::ToolCallStart { id, name },
        w::ProxyEvent::ToolCallIdRenamed { from, to } => E::ToolCallIdRenamed { from, to },
        w::ProxyEvent::ToolCallArgsDelta { id, delta } => E::ToolCallArgsDelta { id, delta },
        w::ProxyEvent::ToolCallDone { call } => E::ToolCallDone(tool_call_in(call)),
        w::ProxyEvent::Usage { usage } => E::Usage(usage_in(usage)),
        w::ProxyEvent::Refusal { text } => E::Refusal(text),
        w::ProxyEvent::Citation { value } => E::Citation(value),
        w::ProxyEvent::ServerToolBlock { value } => E::ServerToolBlock(value),
        w::ProxyEvent::ProviderKeepalive => E::ProviderKeepalive,
        w::ProxyEvent::Progress { kind } => E::Progress(progress_in(kind)),
        w::ProxyEvent::ChunkProgress { kind } => E::ChunkProgress(kind.map(progress_in)),
        w::ProxyEvent::FinalContent { text } => E::FinalContent(text),
        w::ProxyEvent::ReturnedCalls { calls } => E::ReturnedCalls(calls.into_iter().map(tool_call_in).collect()),
        w::ProxyEvent::ThinkingBlocks { value } => E::ThinkingBlocks(value),
        w::ProxyEvent::ProviderState { state } => E::ProviderState(serde_json::from_value(state).map_err(|e| format!("invalid providerState: {e}"))?),
        w::ProxyEvent::Notice { message, warn, notice } => E::Notice { message, warn, notice: notice.map(notice_payload_in) },
        w::ProxyEvent::ServedModel { model } => E::ServedModel(model),
        w::ProxyEvent::ProviderMetadata { value } => E::ProviderMetadata(value),
        w::ProxyEvent::ResponseId { id } => E::ResponseId(id),
        w::ProxyEvent::AccountRouting { provider, account_id, session_account_id } => {
            E::AccountRouting(p::AccountRouting { provider, account_id, session_account_id })
        }
        w::ProxyEvent::AccountSwitching { message, retry_at } => E::AccountStage(p::AccountStage::Switching { message, retry_at }),
        // The PC keeps its account id: the server learns the provider and the time.
        w::ProxyEvent::AccountChanged { provider, at } => E::AccountStage(p::AccountStage::Changed { provider, account_id: String::new(), at }),
        w::ProxyEvent::ToolExcluded { name, index, pointer, reason, message } => {
            return Ok(Incoming::Excluded(p::ToolExclusionReport { name, index: usize::try_from(index).unwrap_or(usize::MAX), pointer, reason, message }));
        }
        w::ProxyEvent::WireRerouted { route } => E::WireRerouted(route),
        w::ProxyEvent::OutputStarted => E::OutputStarted,
        w::ProxyEvent::ContentSummary { has_thinking, block_types } => E::ContentSummary { has_thinking, block_types },
        w::ProxyEvent::Completed { stop, pricing_model, request_ms } => E::Completed {
            pricing_model,
            request_ms,
            stop: stop.map(|s| match s {
                w::ProxyStop::EndTurn => p::StopReason::EndTurn,
                w::ProxyStop::ToolUse => p::StopReason::ToolUse,
                w::ProxyStop::MaxTokens => p::StopReason::MaxTokens,
                w::ProxyStop::StopSequence => p::StopReason::StopSequence,
                w::ProxyStop::ContentFilter => p::StopReason::ContentFilter,
                w::ProxyStop::Refusal => p::StopReason::Refusal,
                w::ProxyStop::ContinueTurn => p::StopReason::ContinueTurn,
                w::ProxyStop::Other { value } => p::StopReason::Other(value),
            }),
        },
        // The owner's checks of a session send are the call's, not an attempt's ([`remote_send`] answers them).
        w::ProxyEvent::TailAsk { .. } | w::ProxyEvent::TailSettle { .. } => return Err("a prompt-cache check is not an attempt's event".to_owned()),
        w::ProxyEvent::AttemptDiscarded => return Ok(Incoming::Discard),
        w::ProxyEvent::AttemptAbandoned { usage, model } => return Ok(Incoming::Abandoned(usage_in(usage), model)),
    }))
}

macro_rules! kinds {
    ($($v:ident),*) => {
        fn kind_out(k: p::ErrorKind) -> w::ProxyErrorKind { match k { $(p::ErrorKind::$v => w::ProxyErrorKind::$v),* } }
        fn kind_in(k: w::ProxyErrorKind) -> p::ErrorKind { match k { $(w::ProxyErrorKind::$v => p::ErrorKind::$v),* } }
    };
}
kinds!(
    Overloaded,
    RateLimited,
    QuotaExhausted,
    Entitlement,
    Billing,
    Auth,
    Permission,
    ContextOverflow,
    RequestTooLarge,
    Policy,
    ServiceTierUnavailable,
    InvalidRequest,
    ImageRejected,
    ReplayRejected,
    ToolSchemaRejected,
    Transient,
    Unknown
);

fn millis(t: SystemTime) -> Option<u64> {
    t.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
}

/// The failure of a call; credential-shaped text in the message and code is redacted and nothing
/// else of this PC leaves it.
pub fn failure_out(e: &p::ProviderError, outcome: w::ProxyOutcome) -> w::ProxyFailure {
    use p::TransportFault as F;
    w::ProxyFailure {
        outcome,
        kind: kind_out(e.kind),
        code: e.code.as_deref().map(|c| redacted_text(c, MAX_ERROR_TEXT)),
        status: e.status,
        retry_after_ms: e.retry_after.map(|d| d.as_millis() as u64),
        reset_at_ms: e.reset_at.and_then(millis),
        quota_scope: e.quota_scope.map(|s| match s {
            p::QuotaScope::Minute => w::ProxyQuotaScope::Minute,
            p::QuotaScope::Day => w::ProxyQuotaScope::Day,
            p::QuotaScope::Plan => w::ProxyQuotaScope::Plan,
        }),
        reauth_required: e.reauth_required,
        should_retry: e.should_retry,
        text_emitted: e.exposure.text_emitted,
        tool_dispatched: e.exposure.tool_dispatched,
        tool_input_cut: e.exposure.tool_input_cut,
        delivery: match e.delivery {
            p::DeliveryState::NotSent | p::DeliveryState::NotProcessed => w::ProxyDelivery::NotSent,
            p::DeliveryState::Ambiguous => w::ProxyDelivery::Ambiguous,
            p::DeliveryState::Accepted => w::ProxyDelivery::Accepted,
        },
        transport: e.transport.as_ref().map(|f| match f {
            F::Connect { os_code } => w::ProxyFault::Connect { os_code: *os_code },
            F::Dns => w::ProxyFault::Dns,
            F::Reset => w::ProxyFault::Reset,
            F::Closed => w::ProxyFault::Closed,
            F::Tls => w::ProxyFault::Tls,
            F::H2GoAway { code } => w::ProxyFault::H2GoAway { code: *code },
            F::H2RstStream { code } => w::ProxyFault::H2RstStream { code: *code },
            F::WsClose { code } => w::ProxyFault::WsClose { code: *code },
            F::KeepaliveExpired { transport } => w::ProxyFault::KeepaliveExpired {
                transport: match transport {
                    TransportKind::Http1 => w::ProxyTransportKind::Http1,
                    TransportKind::Http2 => w::ProxyTransportKind::Http2,
                    TransportKind::WebSocket => w::ProxyTransportKind::WebSocket,
                },
            },
            F::TruncatedStream => w::ProxyFault::TruncatedStream,
            F::Io { os_code } => w::ProxyFault::Io { os_code: *os_code },
            F::TooManyEncodings => w::ProxyFault::TooManyEncodings,
            F::CorruptBody => w::ProxyFault::CorruptBody,
        }),
        message: redacted_text(&e.message, MAX_ERROR_TEXT),
        partial_usage: e.partial_usage.as_deref().map(usage_out),
        partial_model: e.partial_model.as_deref().map(str::to_owned),
        verification_url: e.verification_url.as_deref().map(str::to_owned),
        rejected_tool: e.rejected_tool.as_deref().map(str::to_owned),
        account_blocked: e.account_blocked,
        unsafe_to_retry: e.unsafe_to_retry,
        quota_limit: e.quota_limit.as_deref().map(str::to_owned),
        notices: e
            .notices
            .iter()
            .map(|n| w::ProxyNotice { message: n.message.clone(), warn: n.warn, notice: n.notice.as_ref().map(notice_payload_out) })
            .collect(),
        quota_limit_scope: e.quota_limit_scope.as_ref().and_then(|scope| serde_json::to_value(scope).ok()),
        quota_hold: e.quota_hold.and_then(|hold| serde_json::to_value(hold).ok()),
    }
}

pub fn failure_in(f: w::ProxyFailure) -> Result<(p::ProviderError, w::ProxyOutcome), String> {
    use p::TransportFault as F;
    let mut e = p::ProviderError::new(
        kind_in(f.kind),
        match f.delivery {
            w::ProxyDelivery::NotSent => p::DeliveryState::NotSent,
            w::ProxyDelivery::Ambiguous => p::DeliveryState::Ambiguous,
            w::ProxyDelivery::Accepted => p::DeliveryState::Accepted,
        },
    );
    e.code = f.code;
    e.status = f.status;
    e.retry_after = f.retry_after_ms.map(Duration::from_millis);
    e.reset_at = f.reset_at_ms.map(|ms| UNIX_EPOCH + Duration::from_millis(ms));
    e.quota_scope = f.quota_scope.map(|s| match s {
        w::ProxyQuotaScope::Minute => p::QuotaScope::Minute,
        w::ProxyQuotaScope::Day => p::QuotaScope::Day,
        w::ProxyQuotaScope::Plan => p::QuotaScope::Plan,
    });
    e.reauth_required = f.reauth_required;
    e.should_retry = f.should_retry;
    e.exposure = p::Exposure { text_emitted: f.text_emitted, tool_dispatched: f.tool_dispatched, tool_input_cut: f.tool_input_cut };
    e.transport = f.transport.map(|t| match t {
        w::ProxyFault::Connect { os_code } => F::Connect { os_code },
        w::ProxyFault::Dns => F::Dns,
        w::ProxyFault::Reset => F::Reset,
        w::ProxyFault::Closed => F::Closed,
        w::ProxyFault::Tls => F::Tls,
        w::ProxyFault::H2GoAway { code } => F::H2GoAway { code },
        w::ProxyFault::H2RstStream { code } => F::H2RstStream { code },
        w::ProxyFault::WsClose { code } => F::WsClose { code },
        w::ProxyFault::KeepaliveExpired { transport } => F::KeepaliveExpired {
            transport: match transport {
                w::ProxyTransportKind::Http1 => TransportKind::Http1,
                w::ProxyTransportKind::Http2 => TransportKind::Http2,
                w::ProxyTransportKind::WebSocket => TransportKind::WebSocket,
            },
        },
        w::ProxyFault::TruncatedStream => F::TruncatedStream,
        w::ProxyFault::Io { os_code } => F::Io { os_code },
        w::ProxyFault::TooManyEncodings => F::TooManyEncodings,
        w::ProxyFault::CorruptBody => F::CorruptBody,
    });
    e.message = f.message;
    e.partial_usage = f.partial_usage.map(|u| Box::new(usage_in(u)));
    e.partial_model = f.partial_model.map(String::into_boxed_str);
    e.verification_url = f.verification_url.map(String::into_boxed_str);
    e.rejected_tool = f.rejected_tool.map(String::into_boxed_str);
    e.account_blocked = f.account_blocked;
    e.unsafe_to_retry = f.unsafe_to_retry;
    e.quota_limit = f.quota_limit.map(String::into_boxed_str);
    e.quota_limit_scope = f.quota_limit_scope.and_then(|scope| serde_json::from_value(scope).ok());
    e.quota_hold = f.quota_hold.and_then(|hold| serde_json::from_value(hold).ok());
    e.notices = f.notices.into_iter().map(|n| p::ProviderNotice { message: n.message, warn: n.warn, notice: n.notice.map(notice_payload_in) }).collect();
    mixdog_ai::retry::classify::state_scope(&mut e);
    Ok((e, f.outcome))
}

fn notice_payload_out(payload: &p::NoticePayload) -> w::ProxyNoticePayload {
    w::ProxyNoticePayload {
        code: payload.code.clone(),
        params: payload.params.iter().map(|(k, v)| (k.clone(), redacted_text(v, MAX_DETAIL_TEXT))).collect(),
        detail: payload.detail.as_deref().map(|d| redacted_text(d, MAX_DETAIL_TEXT)),
    }
}

fn notice_payload_in(payload: w::ProxyNoticePayload) -> p::NoticePayload {
    p::NoticePayload { code: payload.code, params: payload.params, detail: payload.detail }
}

fn picker_out(p: &p::PickerFields) -> w::ProxyPicker {
    w::ProxyPicker {
        release_date: p.release_date.clone(),
        access_programs: p.access_programs.clone(),
        model_parameter_options: p
            .model_parameter_options
            .iter()
            .map(|o| w::ProxyParameterOption {
                id: o.id.clone(),
                label: o.label.clone(),
                kind: o.kind.clone(),
                options: o
                    .options
                    .iter()
                    .map(|v| w::ProxyParameterValue { value: v.value.clone(), label: v.label.clone(), context_window: v.context_window })
                    .collect(),
            })
            .collect(),
        parameter_variants: p.parameter_variants.clone(),
        fast_efforts: p.fast_efforts.clone(),
        service_tiers: p
            .service_tiers
            .iter()
            .map(|t| w::ProxyServiceTier { id: t.id.clone(), name: t.name.clone(), description: t.description.clone() })
            .collect(),
        additional_speed_tiers: p.additional_speed_tiers.clone(),
        reasoning_options: p.reasoning_options.iter().map(|r| w::ProxyReasoningOption { kind: r.kind.clone(), values: r.values.clone() }).collect(),
        custom_reasoning: p.custom_reasoning.as_ref().map(|c| w::ProxyCustomReasoning {
            wire_format: c.wire_format.clone(),
            wire_values: c.wire_values.clone(),
            replay: c.replay,
        }),
        tier: p.tier.clone(),
        latest: p.latest,
        description: p.description.clone(),
        default_service_tier: p.default_service_tier.clone(),
        default_model_parameters: p.default_model_parameters.clone(),
        default_fast: p.default_fast,
        supports_max_mode: p.supports_max_mode,
    }
}

fn picker_in(p: w::ProxyPicker) -> p::PickerFields {
    p::PickerFields {
        release_date: p.release_date,
        access_programs: p.access_programs,
        model_parameter_options: p
            .model_parameter_options
            .into_iter()
            .map(|o| p::ParameterOption {
                id: o.id,
                label: o.label,
                kind: o.kind,
                options: o.options.into_iter().map(|v| p::ParameterValue { value: v.value, label: v.label, context_window: v.context_window }).collect(),
            })
            .collect(),
        parameter_variants: p.parameter_variants,
        fast_efforts: p.fast_efforts,
        service_tiers: p.service_tiers.into_iter().map(|t| p::ServiceTier { id: t.id, name: t.name, description: t.description }).collect(),
        additional_speed_tiers: p.additional_speed_tiers,
        reasoning_options: p.reasoning_options.into_iter().map(|r| p::ReasoningOption { kind: r.kind, values: r.values }).collect(),
        custom_reasoning: p.custom_reasoning.map(|c| p::CustomReasoning { wire_format: c.wire_format, wire_values: c.wire_values, replay: c.replay }),
        tier: p.tier,
        latest: p.latest,
        description: p.description,
        default_service_tier: p.default_service_tier,
        default_model_parameters: p.default_model_parameters,
        default_fast: p.default_fast,
        supports_max_mode: p.supports_max_mode,
    }
}
pub fn model_out(m: &p::ModelRecord) -> w::ProxyModel {
    w::ProxyModel {
        id: m.id.clone(),
        display_name: m.display_name.clone(),
        name: m.name.clone(),
        provider_name: m.provider_name.clone(),
        manual: m.manual,
        supports_reasoning_effort_updates: m.supports_reasoning_effort_updates,
        supports_prompt_caching: m.supports_prompt_caching,
        reasoning_content_field: m.reasoning_content_field.clone(),
        context_window: m.context_window,
        max_context_window: m.max_context_window,
        runtime_context_window: m.runtime_context_window,
        max_output_tokens: m.max_output_tokens,
        input_cost_per_m: m.input_cost_per_m.filter(|v| v.is_finite()),
        output_cost_per_m: m.output_cost_per_m.filter(|v| v.is_finite()),
        cache_read_cost_per_m: m.cache_read_cost_per_m.filter(|v| v.is_finite()),
        cache_write_cost_per_m: m.cache_write_cost_per_m.filter(|v| v.is_finite()),
        supports_reasoning: m.supports_reasoning,
        reasoning_levels: m.reasoning_levels.clone(),
        default_reasoning_level: m.default_reasoning_level.clone(),
        supports_images: m.supports_images,
        supports_audio_input: m.supports_audio,
        supports_video_input: m.supports_video,
        hidden: m.hidden,
        raw: m.raw.clone(),
        mode: m.mode.clone(),
        created: m.created,
        alias_target: m.alias_target.clone(),
        wire: m.wire.as_ref().map(wire_out),
        picker: picker_out(&m.picker),
        first_response_budget: None,
        media_wire: None,
    }
}

/// A row of the PC's catalog as the remote catalog lists it (it enriches the row itself).
pub fn catalog_model_out(m: &mixdog_ai::catalog::ModelRecord) -> w::ProxyModel {
    use mixdog_ai::catalog::Capability;
    let tri = |c: Capability| match c {
        Capability::Yes => Some(true),
        Capability::No => Some(false),
        Capability::Unknown => None,
    };
    w::ProxyModel {
        id: m.id.clone(),
        display_name: m.display_name.clone(),
        name: m.name.clone(),
        provider_name: m.provider_name.clone(),
        manual: m.manual,
        supports_reasoning_effort_updates: m.supports_reasoning_effort_updates,
        supports_prompt_caching: tri(m.prompt_caching),
        reasoning_content_field: m.reasoning_content_field.clone(),
        context_window: m.context_window,
        max_context_window: m.max_context_window,
        runtime_context_window: m.runtime_context_window,
        max_output_tokens: m.output_tokens,
        input_cost_per_m: m.rates.input.filter(|v| v.is_finite()),
        output_cost_per_m: m.rates.output.filter(|v| v.is_finite()),
        cache_read_cost_per_m: m.rates.cache_read.filter(|v| v.is_finite()),
        cache_write_cost_per_m: m.rates.cache_write.filter(|v| v.is_finite()),
        supports_reasoning: tri(m.reasoning),
        reasoning_levels: m.reasoning_efforts.clone(),
        default_reasoning_level: m.default_effort.clone(),
        supports_images: tri(m.vision),
        supports_audio_input: m.audio.stated(),
        supports_video_input: m.video.stated(),
        hidden: m.hidden,
        raw: None,
        mode: m.mode.clone(),
        created: m.created,
        alias_target: m.alias_target.clone(),
        wire: m.wire.as_ref().map(wire_out),
        picker: picker_out(&m.picker),
        first_response_budget: None,
        media_wire: None,
    }
}

pub fn model_in(m: w::ProxyModel) -> p::ModelRecord {
    let mut out = p::ModelRecord::new(m.id);
    out.display_name = m.display_name;
    out.name = m.name;
    out.provider_name = m.provider_name;
    out.manual = m.manual;
    out.supports_reasoning_effort_updates = m.supports_reasoning_effort_updates;
    out.supports_prompt_caching = m.supports_prompt_caching;
    out.reasoning_content_field = m.reasoning_content_field;
    out.context_window = m.context_window;
    out.max_context_window = m.max_context_window;
    out.runtime_context_window = m.runtime_context_window;
    out.max_output_tokens = m.max_output_tokens;
    out.input_cost_per_m = m.input_cost_per_m;
    out.output_cost_per_m = m.output_cost_per_m;
    out.cache_read_cost_per_m = m.cache_read_cost_per_m;
    out.cache_write_cost_per_m = m.cache_write_cost_per_m;
    out.supports_reasoning = m.supports_reasoning;
    out.reasoning_levels = m.reasoning_levels;
    out.default_reasoning_level = m.default_reasoning_level;
    out.supports_images = m.supports_images;
    out.supports_audio = m.supports_audio_input;
    out.supports_video = m.supports_video_input;
    out.hidden = m.hidden;
    out.raw = m.raw;
    out.mode = m.mode;
    out.created = m.created;
    out.alias_target = m.alias_target;
    out.wire = m.wire.map(wire_in);
    out.picker = picker_in(m.picker);
    out
}

fn wire_out(w: &p::WireIds) -> w::ProxyWireIds {
    match w {
        p::WireIds::One(id) => w::ProxyWireIds::One(id.clone()),
        p::WireIds::Tiers(tiers) => w::ProxyWireIds::Tiers(tiers.clone()),
    }
}

fn wire_in(w: w::ProxyWireIds) -> p::WireIds {
    match w {
        w::ProxyWireIds::One(id) => p::WireIds::One(id),
        w::ProxyWireIds::Tiers(tiers) => p::WireIds::Tiers(tiers),
    }
}

fn hex(digest: &Digest) -> String {
    mixdog_js::hex_encode(&digest.0)
}

fn unhex(text: &str) -> Option<Digest> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(Digest(out))
}

fn manifest_out(m: &WireManifest) -> w::ProxyManifest {
    let narrow = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    w::ProxyManifest {
        markers: m
            .markers
            .iter()
            .map(|marker| w::ProxyMarker {
                zone: match marker.zone {
                    Zone::Tools => w::ProxyZone::Tools,
                    Zone::System => w::ProxyZone::System,
                    Zone::Messages => w::ProxyZone::Messages,
                },
                ttl_ms: marker.ttl_ms,
                block: narrow(marker.block),
                digest: hex(&marker.digest),
            })
            .collect(),
        boundaries: m.boundaries.iter().map(hex).collect(),
        tail: m.tail.map(narrow),
    }
}

/// The layout a PC described, `None` when it does not read as one (a digest that is not 64 hex digits, a tail outside the
/// markers).
fn manifest_in(m: w::ProxyManifest) -> Option<WireManifest> {
    let markers = m
        .markers
        .into_iter()
        .map(|marker| {
            Some(Marker {
                zone: match marker.zone {
                    w::ProxyZone::Tools => Zone::Tools,
                    w::ProxyZone::System => Zone::System,
                    w::ProxyZone::Messages => Zone::Messages,
                },
                ttl_ms: marker.ttl_ms,
                block: marker.block as usize,
                digest: unhex(&marker.digest)?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let boundaries = m.boundaries.iter().map(|b| unhex(b)).collect::<Option<Vec<_>>>()?;
    let tail = m.tail.map(|t| t as usize);
    if tail.is_some_and(|t| t >= markers.len()) {
        return None;
    }
    // The proxy wire carries no block kinds: a relayed manifest counts every block as its own lookback position.
    Some(WireManifest { markers, boundaries, tail, positions: Vec::new() })
}

fn counters_out(c: Counters) -> w::ProxyCounters {
    w::ProxyCounters { read: c.read, created: c.created, created5m: c.created_5m, created1h: c.created_1h }
}

fn counters_in(c: w::ProxyCounters) -> Counters {
    Counters { read: c.read, created: c.created, created_5m: c.created5m, created_1h: c.created1h }
}

fn cold_out(c: Cold) -> w::ProxyCold {
    match c {
        Cold::Expired => w::ProxyCold::Expired,
        Cold::Unproven => w::ProxyCold::Unproven,
    }
}

fn cold_in(c: w::ProxyCold) -> Cold {
    match c {
        w::ProxyCold::Expired => Cold::Expired,
        w::ProxyCold::Unproven => Cold::Unproven,
    }
}

fn refusal_out(r: TailRefusal) -> w::ProxyTailRefusal {
    match r {
        TailRefusal::Rebuild(ColdRequest { ticket, cold }) => w::ProxyTailRefusal::Rebuild { ticket, cold: cold_out(cold) },
        TailRefusal::Skip(cold) => w::ProxyTailRefusal::Skip { cold: cold_out(cold) },
        TailRefusal::Wait(ticket) => w::ProxyTailRefusal::Wait { ticket },
        // The owner's own book judges here and never answers unjudged; were it to, the PC sends nothing either way.
        TailRefusal::Stale | TailRefusal::Unjudged => w::ProxyTailRefusal::Stale,
    }
}

fn refusal_in(r: w::ProxyTailRefusal) -> TailRefusal {
    match r {
        w::ProxyTailRefusal::Rebuild { ticket, cold } => TailRefusal::Rebuild(ColdRequest { ticket, cold: cold_in(cold) }),
        w::ProxyTailRefusal::Skip { cold } => TailRefusal::Skip(cold_in(cold)),
        w::ProxyTailRefusal::Wait { ticket } => TailRefusal::Wait(ticket),
        w::ProxyTailRefusal::Stale => TailRefusal::Stale,
    }
}

/// The serving account's cache namespace as the owner sees it: a digest of the PC's route (provider endpoint, model and the
/// credential's own identity), so no account file name or key hash of the PC leaves it.
fn opaque_route(route: &TailRoute) -> String {
    use sha2::Digest as _;
    let digest: [u8; 32] = sha2::Sha256::digest(route.0.as_bytes()).into();
    format!("proxy:{}", hex(&Digest(digest)))
}

/// The link from a session send running on this PC back to the session's owner on the server: each ask this PC's adapter
/// makes before a POST goes out as an event of the call, and the owner's verdict comes back by its ask
/// ([`OwnerLink::deliver`]). Once the link to the owner is gone ([`OwnerLink::close`]) every ask, waiting or later, is
/// unjudged and nothing is sent.
pub struct OwnerLink {
    emit: Box<dyn Fn(w::ProxyEvent) + Send + Sync>,
    asks: AtomicU64,
    /// The asks waiting for their verdict; `None` once the link is gone.
    waiting: Mutex<Option<HashMap<u64, tokio::sync::oneshot::Sender<w::ProxyVerdict>>>>,
}

impl OwnerLink {
    /// `emit` writes an event of the call, in order with its other events.
    pub fn new(emit: impl Fn(w::ProxyEvent) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { emit: Box::new(emit), asks: AtomicU64::new(1), waiting: Mutex::new(Some(HashMap::new())) })
    }

    /// The owner's verdict on `ask`; one for an ask that is not waiting (answered, given up) changes nothing.
    pub fn deliver(&self, ask: u64, verdict: w::ProxyVerdict) {
        let waiter = self.waiting.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut().and_then(|waiting| waiting.remove(&ask));
        if let Some(waiter) = waiter {
            let _ = waiter.send(verdict);
        }
    }

    /// The link to the owner is gone: the asks waiting end unjudged, and so does every later one.
    pub fn close(&self) {
        self.waiting.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    }

    /// Asks the owner to judge the POST of `manifest` on `route`; `None` when the owner cannot be reached.
    async fn ask(&self, route: String, manifest: w::ProxyManifest) -> (u64, Option<w::ProxyVerdict>) {
        let ask = self.asks.fetch_add(1, Ordering::Relaxed);
        let (tell, verdict) = tokio::sync::oneshot::channel();
        {
            let mut waiting = self.waiting.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(waiting) = waiting.as_mut() else { return (ask, None) };
            waiting.insert(ask, tell);
        }
        (self.emit)(w::ProxyEvent::TailAsk { ask, route, manifest });
        (ask, verdict.await.ok())
    }
}

/// The gate of a session send on this PC: every POST of the call is judged by the session's owner on the server, asked
/// immediately before the write with the account and the body layout of that POST; its usage goes back as the owner's
/// evidence. The book, the generation and any compaction are the owner's: none of them is kept here.
struct RemoteGate(Arc<OwnerLink>);

impl TailGate for RemoteGate {
    fn admit<'a>(&'a self, admission: Admission<'a>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Verdict> + Send + 'a>> {
        Box::pin(async move {
            loop {
                // Before the ask leaves: the owner judges after this instant, so what elapsed since it bounds what elapsed
                // since the judgement, whatever the two hosts' clocks read.
                let asked = mixdog_rt::time::Instant::now();
                let (ask, verdict) = self.0.ask(opaque_route(admission.route), manifest_out(admission.manifest)).await;
                match verdict {
                    Some(w::ProxyVerdict::Send { holds_ms: Some(holds), .. }) if asked.elapsed() >= std::time::Duration::from_millis(holds) => {
                        (self.0.emit)(w::ProxyEvent::TailSettle { ask, counters: None });
                    }
                    // The permit names the ask, so its settlement reaches the owner's permit for this very POST.
                    Some(w::ProxyVerdict::Send { generation, admitted_at, holds_ms }) => {
                        return Verdict::Send(Permit {
                            id: ask,
                            route: admission.route.clone(),
                            purpose: admission.purpose,
                            manifest: Arc::new(admission.manifest.clone()),
                            dispatched_at: admitted_at,
                            generation,
                            holds_ms,
                        });
                    }
                    Some(w::ProxyVerdict::Refuse { refusal }) => return Verdict::Refuse(refusal_in(refusal)),
                    None => return Verdict::Refuse(TailRefusal::Unjudged),
                }
            }
        })
    }

    fn settle(&self, permit: &Permit, counters: Option<Counters>) {
        (self.0.emit)(w::ProxyEvent::TailSettle { ask: permit.id, counters: counters.map(counters_out) });
    }

    // The PC runs no turn: it offers, claims and decides no rewrite, and holds no book. A refusal goes back to the owner,
    // whose run compacts and sends the rebuilt transcript as a new call.
    fn claim(&self, _: ColdRequest) -> Claim {
        Claim::Stale
    }

    fn resolve(&self, _: u64, _: Resolution) -> Option<mixdog_core_api::domain::cache_tail::Unreduced> {
        None
    }

    fn rebuilt(&self) -> u64 {
        0
    }

    fn snapshot(&self) -> Option<Value> {
        None
    }

    fn generation(&self) -> u64 {
        0
    }

    fn wait_for(&self, _: u64) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(std::future::ready(()))
    }
}

/// The owner's end of a session send: each ask of the PC judged on the session's own book, at the owner's clock, with
/// the purpose and generation of the request it carries; each settlement matched to the permit of its POST.
struct OwnerEnd {
    gate: TailGateHandle,
    purpose: Purpose,
    generation: Option<u64>,
    /// The leave of the failed rewrite this request was decided for, which every POST of the call carries.
    unreduced: Option<mixdog_core_api::domain::cache_tail::Unreduced>,
    permits: HashMap<u64, Permit>,
    /// The refusal of the call's last ask, when it was refused: the call's failure is that refusal.
    refused: Option<TailRefusal>,
}

impl OwnerEnd {
    async fn hear(&mut self, event: w::ProxyEvent, say: &tokio::sync::mpsc::UnboundedSender<Value>) {
        match event {
            w::ProxyEvent::TailAsk { ask, route, manifest } => {
                let verdict = match manifest_in(manifest) {
                    Some(manifest) => {
                        let route = TailRoute(route);
                        self.gate
                            .0
                            .admit(Admission {
                                purpose: self.purpose,
                                route: &route,
                                manifest: &manifest,
                                generation: self.generation,
                                unreduced: self.unreduced,
                            })
                            .await
                    }
                    // A layout that does not read proves nothing: the POST is not sent.
                    None => Verdict::Refuse(TailRefusal::Skip(Cold::Unproven)),
                };
                let verdict = match verdict {
                    Verdict::Send(permit) => {
                        let verdict = w::ProxyVerdict::Send { generation: permit.generation, admitted_at: permit.dispatched_at, holds_ms: permit.holds_ms };
                        self.permits.insert(ask, permit);
                        self.refused = None;
                        verdict
                    }
                    Verdict::Refuse(refusal) => {
                        self.refused = Some(refusal);
                        w::ProxyVerdict::Refuse { refusal: refusal_out(refusal) }
                    }
                };
                // The PC is gone if this fails: its call ends on the stream.
                let _ = say.send(serde_json::json!({ "ask": ask, "verdict": verdict }));
            }
            // Once per permit: a duplicate or a stray settlement finds none.
            w::ProxyEvent::TailSettle { ask, counters } => {
                if let Some(permit) = self.permits.remove(&ask) {
                    self.gate.0.settle(&permit, counters.map(counters_in));
                }
            }
            _ => {}
        }
    }

    /// The call is over: a POST whose usage never came back (the link went mid-stream) reported nothing.
    fn end(self) {
        for permit in self.permits.into_values() {
            self.gate.0.settle(&permit, None);
        }
    }
}

/// The PC's providers by name (`ProviderRegistry::get`).
#[async_trait]
pub trait ProviderLookup: Send + Sync {
    async fn adapter(&self, name: &str) -> Option<Arc<dyn p::ProviderAdapter>>;
}

#[async_trait]
impl ProviderLookup for ProviderRegistry {
    async fn adapter(&self, name: &str) -> Option<Arc<dyn p::ProviderAdapter>> {
        self.get(name).await
    }
}

/// Where the events of a running call go: `modelProxy/run/event` on the connection that asked.
pub trait ProxyEvents: Send + Sync {
    fn emit(&self, event: w::ProxyEvent);

    /// The link back to the session's owner that a session send asks before each POST; `None` where the call arrived on a
    /// path that carries no verdicts back (`modelProxy/run` from a connection), which runs no session send.
    fn owner(&self) -> Option<Arc<OwnerLink>> {
        None
    }
}

/// `quotaUsable`: a forced usage reading per account, decided by
/// `mixdog_ai::service::quota_usable` (the usage service takes the readings). `Err` is a
/// measurement that failed (Node's rejected `measureProviderQuota`): the call fails with its message.
#[async_trait]
pub trait QuotaProbe: Send + Sync {
    async fn usable(&self, provider: &str, model: &str) -> Result<bool, String>;
}

/// `resolveWireRoute`: the PC adapter's wire for a model (its config and roster decide). `None`
/// for an adapter with a single wire (Node: no `resolveWireRoute` method) or a model no offered wire serves.
#[async_trait]
pub trait WireRouter: Send + Sync {
    async fn route(&self, adapter: &dyn p::ProviderAdapter, model: &str, context: w::ProxyRouteContext) -> Result<Option<w::ProxyWireRoute>, p::ProviderError>;
}

/// `providerConfig`: the PC's registry as `mixdog_ai::service::model_proxy::public_provider_config`
/// projects it, and whether the registry is loaded. `Err` is a registry that could not be loaded
/// (the call fails with its message).
#[async_trait]
pub trait ProviderConfigSource: Send + Sync {
    async fn public(&self) -> Result<(Vec<(String, w::ProxyProviderInfo)>, bool), String>;
}

pub struct ProxyRunner {
    pub providers: Arc<dyn ProviderLookup>,
    pub broker: Arc<ModelBroker>,
    pub quota: Arc<dyn QuotaProbe>,
    pub wire: Arc<dyn WireRouter>,
    pub config: Arc<dyn ProviderConfigSource>,
    /// The PC's catalog: listModels answers from its snapshot; refresh re-reads it first.
    pub catalog: Arc<mixdog_ai::catalog::CatalogService>,
}

/// The events of a send, with the tools its adapter left out (reported to the request's sink while it encodes)
/// sent ahead of the next event, in the order they happened.
struct EventSink<'a> {
    events: &'a dyn ProxyEvents,
    excluded: std::sync::mpsc::Receiver<p::ToolExclusionReport>,
}

impl EventSink<'_> {
    fn flush_excluded(&self) {
        while let Ok(report) = self.excluded.try_recv() {
            let text = |value: &str| redacted_text(value, MAX_DETAIL_TEXT);
            self.events.emit(w::ProxyEvent::ToolExcluded {
                name: text(&report.name),
                index: report.index as u64,
                pointer: text(&report.pointer),
                reason: text(&report.reason),
                message: text(&report.message),
            });
        }
    }
}

impl AttemptSink for EventSink<'_> {
    fn event(&mut self, event: p::StreamEvent) {
        self.flush_excluded();
        self.events.emit(event_out(&event));
    }
    fn discard(&mut self) {
        self.flush_excluded();
        self.events.emit(w::ProxyEvent::AttemptDiscarded);
    }
    fn abandoned(&mut self, usage: &p::Usage, model: Option<&str>) {
        self.flush_excluded();
        self.events.emit(w::ProxyEvent::AttemptAbandoned { usage: usage_out(usage), model: model.map(str::to_owned) });
    }
    /// A notice the adapter raised as a stage (`raise_coded_notice_once`) crosses as the notice event; the other stages
    /// are this PC's own display.
    fn stage(&mut self, stage: &str, payload: Option<serde_json::Value>) {
        if stage != "notice" {
            return;
        }
        let Some(payload) = payload else { return };
        let Some(message) = payload.get("message").and_then(serde_json::Value::as_str) else { return };
        let notice = payload.get("code").and_then(serde_json::Value::as_str).map(|code| p::NoticePayload {
            code: code.to_owned(),
            params: payload.get("params").cloned().and_then(|params| serde_json::from_value(params).ok()).unwrap_or_default(),
            detail: payload.get("detail").and_then(serde_json::Value::as_str).map(str::to_owned),
        });
        self.event(p::StreamEvent::Notice {
            message: message.to_owned(),
            warn: payload.get("tone").and_then(serde_json::Value::as_str) == Some("warn"),
            notice,
        });
    }
}

fn refusal(code: &str, message: String, kind: p::ErrorKind) -> w::ProxyFailure {
    let mut error = p::ProviderError::new(kind, p::DeliveryState::NotSent);
    error.code = Some(code.to_owned());
    error.message = message;
    failure_out(&error, w::ProxyOutcome::Provider)
}

/// The reason this PC's latest listing of a provider stated, as it crosses with the rows: the failure the PC recorded (its
/// kind, code, status and text), and in `should_retry` whether this PC tells it (`Some(false)`: the user can act on it, and
/// asking again gives the same answer; [`told_as_on_the_pc`] reads it).
fn reason_out(reason: &mixdog_ai::catalog::ListingReason) -> w::ProxyFailure {
    let mut error = reason.failure();
    error.should_retry = Some(!reason.told);
    failure_out(&error, w::ProxyOutcome::Provider)
}

/// A listing failure of the PC, told on this server exactly when the PC tells it ([`reason_out`]).
fn told_as_on_the_pc(mut error: p::ProviderError) -> p::ProviderError {
    error.lasting |= error.should_retry == Some(false);
    error
}

/// `refusal(message, code, status)` of the host's admission (model-proxy-host.ts `admitPayload`): an `Error` with a code and an
/// HTTP status, which the sender reads as the kind that status means.
fn refusal_with_status(code: &str, message: &str, kind: p::ErrorKind, status: u16) -> w::ProxyFailure {
    let mut error = p::ProviderError::new(kind, p::DeliveryState::NotSent);
    error.code = Some(code.to_owned());
    error.status = Some(status);
    error.message = message.to_owned();
    failure_out(&error, w::ProxyOutcome::Provider)
}

/// A call whose payload is past what this PC accepts from a server (`MODEL_PROXY_REQUEST_TOO_LARGE`, 413).
pub fn request_too_large() -> w::ProxyFailure {
    refusal_with_status("MODEL_PROXY_REQUEST_TOO_LARGE", "The model call is larger than this PC accepts from a server.", p::ErrorKind::RequestTooLarge, 413)
}

/// A call that would take the data this PC holds for the server past its bound (`MODEL_PROXY_BUSY`, 429).
pub fn busy() -> w::ProxyFailure {
    refusal_with_status(
        "MODEL_PROXY_BUSY",
        "This PC is already holding as much model-call data for this server as it accepts; try again shortly.",
        p::ErrorKind::RateLimited,
        429,
    )
}

/// A call that failed with a plain `Error` (no code, no status): the record Node answers with.
fn plain_failure(message: String) -> w::ProxyFailure {
    let mut error = p::ProviderError::new(p::ErrorKind::Unknown, p::DeliveryState::NotSent);
    error.message = message;
    failure_out(&error, w::ProxyOutcome::Provider)
}

/// `cancelledError()` (model-proxy-host.ts): the abort of a call the server gave up.
fn cancelled_failure() -> w::ProxyFailure {
    let mut error = p::ProviderError::new(p::ErrorKind::Transient, p::DeliveryState::Ambiguous);
    error.message = "The remote session cancelled the model call.".into();
    failure_out(&error, w::ProxyOutcome::Provider)
}

/// `isProviderAllowed` (model-proxy-host.ts): the host's saved list; `None` is every provider enabled on this PC.
fn allows(allowed: Option<&[String]>, name: &str) -> bool {
    allowed.is_none_or(|list| list.iter().any(|entry| entry == name))
}

/// `providerNotAllowed` (model-proxy-host.ts).
fn not_allowed(name: &str) -> w::ProxyFailure {
    refusal("MODEL_PROXY_PROVIDER_NOT_ALLOWED", format!("This PC does not let this server use provider \"{name}\"."), p::ErrorKind::InvalidRequest)
}

impl ProxyRunner {
    /// `modelProxy/run`: one call of a server core, on this PC's provider of the same name. `allowed` is the
    /// list the asking host may use (`ModelProxyRunParams::allowed_providers`); a provider outside it is neither
    /// named in the config answer nor reachable by any call.
    #[allow(clippy::result_large_err, reason = "preserve canonical ProviderError/CoreError payloads and the established domain error contract without boxing")]
    pub async fn run(
        &self,
        call: w::ProxyCall,
        allowed: Option<&[String]>,
        events: &dyn ProxyEvents,
        cancel: &CancellationToken,
    ) -> Result<w::ProxyAnswer, w::ProxyFailure> {
        // A call given up reads nothing of this PC's (`signal.throwIfAborted()`, model-proxy-host.ts `execute`).
        if cancel.is_cancelled() {
            return Err(cancelled_failure());
        }
        // "Restricted to the provider the daemon named": checked before the provider is looked up (host.ts:713).
        if let w::ProxyCall::QuotaUsable { provider, .. }
        | w::ProxyCall::ResolveWireRoute { provider, .. }
        | w::ProxyCall::ListModels { provider, .. }
        | w::ProxyCall::Send { provider, .. }
        | w::ProxyCall::SessionSend { provider, .. } = &call
            && !provider.is_empty()
            && !allows(allowed, provider)
        {
            return Err(not_allowed(provider));
        }
        match call {
            w::ProxyCall::ProviderConfig => {
                let (mut providers, ready) = self.config.public().await.map_err(plain_failure)?;
                // `publicProviderConfig`: a provider the server may not use is not even named to it.
                providers.retain(|(name, _)| allows(allowed, name));
                Ok(w::ProxyAnswer::ProviderConfig { providers, ready: Some(ready) })
            }
            w::ProxyCall::QuotaUsable { provider, model } => {
                self.adapter(&provider).await?;
                if cancel.is_cancelled() {
                    return Err(cancelled_failure());
                }
                Ok(w::ProxyAnswer::Usable { usable: self.quota.usable(&provider, &model).await.map_err(plain_failure)? })
            }
            w::ProxyCall::ResolveWireRoute { provider, model, context } => {
                let adapter = self.adapter(&provider).await?;
                if cancel.is_cancelled() {
                    return Err(cancelled_failure());
                }
                let route = self.wire.route(adapter.as_ref(), &model, context).await.map_err(|e| failure_out(&e, w::ProxyOutcome::Provider))?;
                Ok(w::ProxyAnswer::Route { route })
            }
            w::ProxyCall::ListModels { provider, refresh, learn_media } => self.models_answer(&provider, refresh, learn_media.as_deref()).await,
            // A 1.4.5 server (or a send no session owns) has no cache-tail judgement: serving it as 1.4.5 did is no regression.
            w::ProxyCall::Send { provider, request } => self.send(&provider, request, None, events, cancel).await,
            // A session's transcript: each POST is judged by its owner, asked over the call's own link.
            w::ProxyCall::SessionSend { provider, request } => {
                let Some(owner) = events.owner() else {
                    return Err(refusal(
                        "MODEL_PROXY_SESSION_UNSUPPORTED",
                        "The app on your PC is too old to send this request; update the app on your PC.".to_owned(),
                        p::ErrorKind::InvalidRequest,
                    ));
                };
                self.send(&provider, request, Some(owner), events, cancel).await
            }
        }
    }

    #[allow(clippy::result_large_err, reason = "preserve canonical ProviderError/CoreError payloads and the established domain error contract without boxing")]
    async fn models_answer(&self, provider: &str, refresh: bool, learn_media: Option<&str>) -> Result<w::ProxyAnswer, w::ProxyFailure> {
        let adapter = self.adapter(provider).await?;
        if let Some(model) = learn_media {
            adapter.learn_media(&listing_request(model)).await.map_err(|e| failure_out(&e, w::ProxyOutcome::Provider))?;
        }
        if refresh {
            self.catalog.refresh().await;
        }
        let snapshot = self.catalog.snapshot();
        let id = mixdog_protocol::ProviderId::from(provider);
        let models = snapshot.models_of(&id);
        let status = snapshot.status.get(&id);
        let budget = |id: &str| {
            adapter.first_response_budget(id, None).and_then(|b| {
                Some(w::ProxyBudget {
                    transport_ms: u64::try_from(b.transport_ms).ok().filter(|ms| *ms > 0)?,
                    semantic_ms: u64::try_from(b.semantic_ms).ok().filter(|ms| *ms > 0)?,
                })
            })
        };
        // The listing's outcome as this PC holds it: its rows, whether they are its whole answer, and the reason its latest
        // answered listing stated (one still running past its deadline has answered nothing yet).
        let mut listed = Vec::with_capacity(models.len());
        for m in models {
            let mut row = w::ProxyModel { first_response_budget: budget(&m.id), ..catalog_model_out(m) };
            if row.supports_audio_input == Some(true) || row.supports_video_input == Some(true) {
                row.media_wire = media_wire_out(adapter.as_ref(), &m.id).await;
            }
            listed.push(row);
        }
        Ok(w::ProxyAnswer::Models {
            models: listed,
            complete: Some(matches!(status, Some(mixdog_ai::catalog::ProviderStatus::Ok))),
            reason: status.and_then(mixdog_ai::catalog::ProviderStatus::reason).filter(|reason| reason.answered).map(reason_out),
        })
    }

    /// One send of the server's `request` on this PC's provider `provider`, with every attempt's events. `owner`: the
    /// session that owns the request's transcript judges each POST (no owner: nothing judges it).
    #[allow(clippy::result_large_err, reason = "preserve canonical ProviderError/CoreError payloads and the established domain error contract without boxing")]
    async fn send(
        &self,
        provider: &str,
        request: Box<w::ProxyRequest>,
        owner: Option<Arc<OwnerLink>>,
        events: &dyn ProxyEvents,
        cancel: &CancellationToken,
    ) -> Result<w::ProxyAnswer, w::ProxyFailure> {
        let provider = provider.to_owned();
        let adapter = self.adapter(&provider).await?;
        let forked = request.options.forked_transport_scope;
        let mut request = request_in(*request).map_err(|e| refusal("MODEL_PROXY_REQUEST_INVALID", e.0, p::ErrorKind::InvalidRequest))?;
        // The owner's book is the one that judges: the generation and the purpose are the owner's, never stamped here.
        request.options.tail_gate = owner.map(|owner| TailGateHandle(Arc::new(RemoteGate(owner))));
        // A request the server forked from a session gets a scope allocated here (`forkTransportScope(sessionId || name,
        // 'proxy')`), released when it ends whatever the outcome (`disposeTransportScope`).
        let scope = forked
            .then(|| format!("{}#proxy:{}", request.options.session_id.as_deref().filter(|id| !id.is_empty()).unwrap_or(&provider), uuid::Uuid::new_v4()));
        request.options.transport_scope.clone_from(&scope);
        // The server's tools this PC's adapter leaves out go back to the server (Node's `onToolExcluded`).
        let (excluded, reports) = std::sync::mpsc::channel();
        request.options.on_tool_excluded = Some(p::ToolExclusionSink(Arc::new(move |report| {
            let _ = excluded.send(report);
        })));
        let key = LaneKey::new(provider.as_str().into(), "default");
        let lane = self.broker.admission().lane(&key, process_lane_settings()(&key));
        let send = SendRequest { request: Arc::new(request), lane, admission: AdmissionRequest::default() };
        let mut sink = EventSink { events, excluded: reports };
        let sent = self.broker.send(adapter.as_ref(), send, &mut sink, cancel).await;
        if let Some(scope) = &scope {
            adapter.release_transport_scope(scope);
        }
        sink.flush_excluded();
        match sent {
            Ok(attempts) => Ok(w::ProxyAnswer::Sent { attempts }),
            Err(SendError::Provider(e)) => Err(failure_out(&e, w::ProxyOutcome::Provider)),
            Err(SendError::Exhausted(e)) => Err(failure_out(&e, w::ProxyOutcome::Exhausted)),
            Err(SendError::Fallback { model, last }) => Err(failure_out(&last, w::ProxyOutcome::Fallback { model })),
            Err(SendError::Admission(e)) => {
                let mut error = p::ProviderError::new(p::ErrorKind::Transient, p::DeliveryState::NotSent);
                error.message = e.to_string();
                Err(failure_out(&error, w::ProxyOutcome::Admission))
            }
            Err(SendError::Cancelled) => Err(cancelled_failure()),
        }
    }

    #[allow(clippy::result_large_err, reason = "preserve canonical ProviderError/CoreError payloads and the established domain error contract without boxing")]
    async fn adapter(&self, name: &str) -> Result<Arc<dyn p::ProviderAdapter>, w::ProxyFailure> {
        self.providers
            .adapter(name)
            .await
            .ok_or_else(|| refusal("MODEL_PROXY_PROVIDER_UNAVAILABLE", format!("Provider \"{name}\" is not enabled on this PC."), p::ErrorKind::InvalidRequest))
    }
}

pub(super) fn transient(message: &str, delivery: p::DeliveryState) -> p::ProviderError {
    let mut error = p::ProviderError::new(p::ErrorKind::Transient, delivery);
    error.message = message.to_owned();
    error
}

fn execution_error(error: ProxyError) -> SendError {
    match error {
        // No PC is there for the call (none connected, or one too old for it): opening or updating the PC app ends it.
        ProxyError::Absent(message) => {
            let mut error = transient(&message, p::DeliveryState::NotSent);
            error.lasting = true;
            SendError::Provider(error)
        }
        // A connected PC that did not take the call up may take the next one.
        ProxyError::Unavailable(message) => SendError::Provider(transient(&message, p::DeliveryState::NotSent)),
        ProxyError::Lost(message) => SendError::Provider(transient(&message, p::DeliveryState::Ambiguous)),
        ProxyError::Cancelled => SendError::Cancelled,
        ProxyError::Remote(value) => match serde_json::from_value::<w::ProxyFailure>(value.clone()).ok().map(failure_in) {
            Some(Ok((error, w::ProxyOutcome::Exhausted))) => SendError::Exhausted(error),
            Some(Ok((last, w::ProxyOutcome::Fallback { model }))) => SendError::Fallback { model, last },
            Some(Ok((error, _))) => SendError::Provider(error),
            _ => SendError::Provider(transient(&format!("model proxy call failed: {value}"), p::DeliveryState::Ambiguous)),
        },
    }
}

#[allow(clippy::result_large_err, reason = "preserve canonical ProviderError/CoreError payloads and the established domain error contract without boxing")]
async fn session_exchange(
    transport: &dyn ModelProxyTransport,
    call: Value,
    on_event: &mut (dyn FnMut(Value) + Send),
    checks: &mut tokio::sync::mpsc::UnboundedReceiver<w::ProxyEvent>,
    mut owner: OwnerEnd,
    cancel: &CancellationToken,
) -> Result<Value, SendError> {
    let (say, back) = tokio::sync::mpsc::unbounded_channel();
    let answer = {
        let exchange = transport.execute_duplex(call, on_event, back, cancel);
        tokio::pin!(exchange);
        loop {
            tokio::select! {
                biased;
                Some(check) = checks.recv() => owner.hear(check, &say).await,
                answer = &mut exchange => break answer,
            }
        }
    };
    while let Ok(check) = checks.try_recv() {
        owner.hear(check, &say).await;
    }
    let refused = owner.refused;
    owner.end();
    answer.map_err(execution_error).map_err(|error| match (error, refused) {
        (SendError::Provider(mut error), Some(refusal)) => {
            error.tail_refusal = Some(refusal);
            SendError::Provider(error)
        }
        (SendError::Exhausted(mut error), Some(refusal)) => {
            error.tail_refusal = Some(refusal);
            SendError::Exhausted(error)
        }
        (error, _) => error,
    })
}

/// A proxied send, the server end of `ModelBroker::send`: the stored attachments the request
/// carries are inlined (newest first, under one byte budget), the call goes to the PC, and the
/// events of each attempt reach `sink`. Returns the attempts the PC's broker made.
///
/// A request with a `tail_gate` goes as a session send: the PC asks before each POST and this end
/// judges it on the session's book; the PC sends only what was admitted, and a refusal is the
/// call's failure. Any other request goes out unjudged.
#[allow(clippy::result_large_err, reason = "preserve canonical ProviderError/CoreError payloads and the established domain error contract without boxing")]
pub async fn remote_send(
    transport: &dyn ModelProxyTransport,
    attachments: &dyn AttachmentReader,
    provider: &str,
    request: &p::ModelRequest,
    sink: &mut dyn AttemptSink,
    cancel: &CancellationToken,
) -> Result<u32, SendError> {
    let mut request = request.clone();
    inline_attachments(&mut request.messages, attachments, MODEL_PROXY_INLINE_MAX_BYTES)
        .await
        .map_err(|e| SendError::Provider(transient(&e, p::DeliveryState::NotSent)))?;
    let wire = Box::new(request_out(&request));
    let call = match request.options.tail_gate {
        Some(_) => w::ProxyCall::SessionSend { provider: provider.to_owned(), request: wire },
        None => w::ProxyCall::Send { provider: provider.to_owned(), request: wire },
    };
    let call = serde_json::to_value(&call).map_err(|e| SendError::Provider(transient(&e.to_string(), p::DeliveryState::NotSent)))?;
    let excluded = request.options.on_tool_excluded.clone();
    let (heard, mut checks) = tokio::sync::mpsc::unbounded_channel();
    let mut on_event = |value: Value| {
        // An event this core cannot read is dropped: deltas are hints and the terminal event decides.
        let Ok(event) = serde_json::from_value::<w::ProxyEvent>(value) else { return };
        if matches!(event, w::ProxyEvent::TailAsk { .. } | w::ProxyEvent::TailSettle { .. }) {
            let _ = heard.send(event);
            return;
        }
        match event_in(event) {
            Ok(Incoming::Event(event)) => sink.event(event),
            Ok(Incoming::Excluded(report)) => {
                if let Some(excluded) = &excluded {
                    excluded.report(report);
                }
            }
            Ok(Incoming::Discard) => sink.discard(),
            Ok(Incoming::Abandoned(usage, model)) => sink.abandoned(&usage, model.as_deref()),
            Err(_) => {}
        }
    };
    let answer = match request.options.tail_gate.clone() {
        None => mixdog_ai::broker::execute_via_proxy(transport, call, &mut on_event, cancel).await.map_err(execution_error),
        Some(gate) => {
            if cancel.is_cancelled() {
                return Err(SendError::Cancelled);
            }
            let owner = OwnerEnd {
                gate,
                purpose: request.options.tail_purpose,
                generation: request.options.tail_generation,
                unreduced: request.options.tail_unreduced,
                permits: HashMap::new(),
                refused: None,
            };
            session_exchange(transport, call, &mut on_event, &mut checks, owner, cancel).await
        }
    }?;
    match serde_json::from_value::<w::ProxyAnswer>(answer.clone()).ok() {
        Some(w::ProxyAnswer::Sent { attempts }) => Ok(attempts),
        _ => Err(SendError::Provider(transient(&format!("model proxy answered a send with {answer}"), p::DeliveryState::Ambiguous))),
    }
}

/// A request that only names `model`, to ask an adapter about it.
fn listing_request(model: &str) -> p::ModelRequest {
    p::ModelRequest { model: model.to_owned(), messages: Vec::new(), tools: Vec::new(), options: p::RequestOptions::default() }
}

/// The form `adapter` sends `model` audio and video in, as the wire names it.
async fn media_wire_out(adapter: &dyn p::ProviderAdapter, model: &str) -> Option<String> {
    match adapter.media_wire(&listing_request(model)).await {
        MediaWire::None => None,
        wire => serde_json::to_value(wire).ok()?.as_str().map(str::to_owned),
    }
}

/// When a PC was asked for its models: the client generation, and the place among all the asks.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Asked {
    generation: u64,
    order: u64,
}

/// What a PC's listings state of a provider's models.
#[derive(Default)]
struct Listed {
    asked: Asked,
    /// The PC listed every model it has.
    complete: bool,
    models: HashMap<String, (MediaInputs, MediaWire)>,
}

/// Whether a row states the form of a model that reads audio or video: the PC knows it.
fn is_learned((inputs, wire): &(MediaInputs, MediaWire)) -> bool {
    *wire != MediaWire::Unlearned && (inputs.audio == Some(true) || inputs.video == Some(true))
}

/// The audio and video each model of the PC takes, as its listings state it: what the model reads and the form its endpoint
/// takes. One table for all the stand-ins of a registry, so a provider built anew keeps what was listed.
#[derive(Default)]
pub struct ListedMedia {
    listed: Mutex<HashMap<String, Listed>>,
    asks: std::sync::atomic::AtomicU64,
    /// The client generation; without one the PC is always the same.
    epoch: Option<Arc<dyn ClientEpoch>>,
}

impl ListedMedia {
    pub fn new(epoch: Arc<dyn ClientEpoch>) -> Self {
        Self { epoch: Some(epoch), ..Self::default() }
    }

    fn listed(&self) -> std::sync::MutexGuard<'_, HashMap<String, Listed>> {
        self.listed.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn generation(&self) -> u64 {
        self.epoch.as_ref().map_or(0, |epoch| *epoch.client_epoch().borrow())
    }

    fn ask(&self) -> Asked {
        Asked { generation: self.generation(), order: self.asks.fetch_add(1, std::sync::atomic::Ordering::Relaxed) }
    }

    /// What the PC connected now takes for `model`; an earlier PC's word is none.
    pub fn of(&self, provider: &str, model: &str) -> (MediaInputs, MediaWire) {
        let generation = self.generation();
        self.listed()
            .get(provider)
            .filter(|listed| listed.asked.generation == generation)
            .and_then(|listed| listed.models.get(model))
            .copied()
            .unwrap_or_default()
    }

    /// Whether the PC connected now has said what it takes for `model`, or that it has yet to learn it, by naming it or by a
    /// complete listing without it.
    pub fn knows(&self, provider: &str, model: &str) -> bool {
        let generation = self.generation();
        self.listed().get(provider).is_some_and(|listed| listed.asked.generation == generation && (listed.complete || listed.models.contains_key(model)))
    }

    fn hear(&self, provider: &str, models: &[w::ProxyModel], complete: bool, asked: Asked) {
        let mut listed = self.listed();
        let kept = listed.entry(provider.to_owned()).or_default();
        let rows = models.iter().map(|m| {
            // A form this server does not know is one whose limits and formats it cannot check.
            let wire = m.media_wire.as_deref().and_then(|name| serde_json::from_value(name.into()).ok()).unwrap_or_default();
            (m.id.clone(), (MediaInputs { audio: m.supports_audio_input, video: m.supports_video_input }, wire))
        });
        let same_pc = kept.asked.generation == asked.generation;
        // A PC lists while it learns: whichever answer comes last, `unlearned` never takes the place of what it has learned.
        if asked < kept.asked {
            for (id, row) in rows.filter(|(_, row)| same_pc && is_learned(row)) {
                if let Some(open) = kept.models.get_mut(&id).filter(|open| open.1 == MediaWire::Unlearned) {
                    open.1 = row.1;
                }
            }
            return;
        }
        let before = if complete || !same_pc { std::mem::take(kept).models } else { kept.models.clone() };
        kept.asked = asked;
        kept.complete |= complete;
        kept.models.extend(rows.map(|(id, mut row)| {
            if row.1 == MediaWire::Unlearned
                && let Some(learned) = before.get(&id).filter(|known| same_pc && is_learned(known))
            {
                row.1 = learned.1;
            }
            (id, row)
        }));
    }
}

/// The PC's model listing as the remote catalog sees it (`ModelProxyProvider.listModels` /
/// `_refreshModelCache`, model-proxy-provider.mjs:159-165). Each listing replaces the first-response budgets the PC
/// reported per model (Node's adopted `modelInfo`).
pub struct ProxyListing {
    transport: Arc<dyn ModelProxyTransport>,
    provider: String,
    budgets: Mutex<HashMap<String, p::FirstResponseBudget>>,
    pub(super) media: Arc<ListedMedia>,
}

impl ProxyListing {
    pub fn new(transport: Arc<dyn ModelProxyTransport>, provider: String, media: Arc<ListedMedia>) -> Self {
        Self { transport, provider, budgets: Mutex::default(), media }
    }

    /// The budget the PC's catalog states for `model`, as the last listing reported it.
    pub fn budget(&self, model: &str) -> Option<p::FirstResponseBudget> {
        self.budgets.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(model).copied()
    }

    #[allow(clippy::result_large_err, reason = "preserve canonical ProviderError/CoreError payloads and the established domain error contract without boxing")]
    pub(super) async fn ask(&self, refresh: bool, learn_media: Option<&str>) -> Result<p::ListedRoster, p::ProviderError> {
        let asked = self.media.ask();
        let call = w::ProxyCall::ListModels { provider: self.provider.clone(), refresh, learn_media: learn_media.map(str::to_owned) };
        let call = serde_json::to_value(call).map_err(|e| transient(&e.to_string(), p::DeliveryState::NotSent))?;
        let answer = ask_pc(self.transport.as_ref(), call).await.map_err(told_as_on_the_pc)?;
        match serde_json::from_value::<w::ProxyAnswer>(answer)
            .map_err(|e| transient(&format!("model proxy answered a listing wrongly: {e}"), p::DeliveryState::Ambiguous))?
        {
            w::ProxyAnswer::Models { models, complete, reason } => {
                let complete = complete == Some(true);
                self.media.hear(&self.provider, &models, complete, asked);
                let mut budgets = self.budgets.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if complete {
                    budgets.clear();
                }
                budgets.extend(models.iter().filter_map(|m| Some((m.id.clone(), budget_in(m.first_response_budget?)?))));
                let cause = reason.map(|reason| match failure_in(reason) {
                    Ok((error, _)) => told_as_on_the_pc(error),
                    Err(unread) => transient(&format!("model proxy answered a listing reason wrongly: {unread}"), p::DeliveryState::Ambiguous),
                });
                Ok(p::ListedRoster {
                    rows: models.into_iter().map(model_in).collect(),
                    provenance: p::Provenance::Proxied { complete },
                    identity: Default::default(),
                    cause,
                    rest: None,
                    on_published: None,
                })
            }
            _ => Err(transient("model proxy answered a listing with another result", p::DeliveryState::Ambiguous)),
        }
    }
}

/// One call of the PC that streams nothing (a listing, a wire route): its answer, or its failure as the provider error it
/// stands for.
#[allow(clippy::result_large_err, reason = "preserve canonical ProviderError/CoreError payloads and the established domain error contract without boxing")]
pub(super) async fn ask_pc(transport: &dyn ModelProxyTransport, call: Value) -> Result<Value, p::ProviderError> {
    let mut ignore = |_: Value| {};
    transport.execute(call, &mut ignore, &CancellationToken::new()).await.map_err(|e| match execution_error(e) {
        SendError::Provider(e) | SendError::Exhausted(e) => e,
        SendError::Fallback { last, .. } => last,
        _ => transient(pc_left(), p::DeliveryState::Ambiguous),
    })
}

/// What a call reads as whose PC went away while it ran (Node's `disconnect('the desktop client disconnected')`).
pub(super) fn pc_left() -> &'static str {
    mixdog_core_api::model_proxy_unavailable_text(&mixdog_core_api::CoreError::CapabilityUnavailable {
        capability: "desktopHost".into(),
        detail: mixdog_core_api::host::CLAIMANT_CLOSED.into(),
    })
}

/// A first-response budget the PC reported, both figures positive (`reportedBudget`).
pub(super) fn budget_in(budget: w::ProxyBudget) -> Option<p::FirstResponseBudget> {
    let ms = |value: u64| i64::try_from(value).ok().filter(|ms| *ms > 0);
    Some(p::FirstResponseBudget { transport_ms: ms(budget.transport_ms)?, semantic_ms: ms(budget.semantic_ms)? })
}

#[async_trait]
impl p::ModelListing for ProxyListing {
    /// The catalog's refresh: the PC re-reads its provider first (`_refreshModelCache`).
    async fn list_models(&self) -> Result<Vec<p::ModelRecord>, p::ProviderError> {
        Ok(self.list_roster().await?.rows)
    }

    async fn list_roster(&self) -> Result<p::ListedRoster, p::ProviderError> {
        self.ask(true, None).await
    }
}

/// The server's stored attachments (`mixdog_store::blobs::BlobStore`), read on the interactive lane.
pub struct StoreAttachments {
    pub store: mixdog_store::blobs::BlobStore,
    pub interactive: mixdog_rt::InteractiveIo,
}

#[async_trait]
impl AttachmentReader for StoreAttachments {
    /// `reference` is the 64 lowercase hex digits of the blob's SHA-256 (attachments/store.mjs).
    async fn read(&self, reference: &str) -> Result<Vec<u8>, ReadError> {
        use mixdog_store::blobs::BlobError;
        if reference.len() != 64 || !reference.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(ReadError::Other("prompt attachment reference is invalid".into()));
        }
        let digest = mixdog_store::schema::bounded::Digest::try_from(format!("sha256:{reference}")).map_err(|e| ReadError::Other(e.to_string()))?;
        let store = self.store.clone();
        let read = mixdog_core_base::support::on_lane_wait(self.interactive, &CancellationToken::new(), move |lane| store.read(lane, &digest))
            .await
            .map_err(|e| ReadError::Other(e.to_string()))?;
        match read {
            // A file of no bytes is ATTACHMENT_INVALID (`readAttachmentBuffer`, size <= 0): permanent.
            Ok(bytes) if bytes.is_empty() || bytes.len() > MODEL_PROXY_INLINE_MAX_BYTES => Err(ReadError::Permanent),
            Ok(bytes) => Ok(bytes),
            Err(BlobError::Missing { .. } | BlobError::Corrupt { .. }) => Err(ReadError::Permanent),
            // Node's `readFileSync` throws `<CODE>: <description>, open '<path>'`.
            Err(BlobError::Io(e)) => {
                let failure = mixdog_core_base::support::FsFailure { error: e.source, step: mixdog_core_base::support::FsStep::Open(e.path) };
                Err(ReadError::Other(match mixdog_core_base::support::io_failure("attachments", &failure) {
                    mixdog_core_api::error::CoreError::DomainError { message: Some(message), .. } => message.to_string(),
                    other => other.to_string(),
                }))
            }
            Err(e) => Err(ReadError::Other(e.to_string())),
        }
    }
}

#[cfg(test)]
#[path = "model_proxy_tests.rs"]
pub(super) mod tests;
