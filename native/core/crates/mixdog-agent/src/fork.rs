//! The fork of a request the main loop already sent (Node `request-fork.mjs`): its messages unchanged,
//! then the reply that request produced with a stub result per tool call, then one appended user turn.
//! Reusing the saved options keeps the model, system prompt, tools and cache-relevant options identical,
//! so the provider's prompt cache serves the prefix.

use std::sync::Arc;

use mixdog_ai::providers::anthropic::takes_effort_updates;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::TransportFault;
use tokio_util::sync::CancellationToken;

use crate::cache_observation::is_anthropic;
use crate::compact::estimate::MessageMeter;
use crate::compact::tool_schema::RequestTools;
use crate::compact::tool_schema::estimate_request_reserve_tokens;
use crate::env::or_cancelled;
use crate::message::AgentMessage;
use crate::message::Source;
use crate::message::ToolKind;
use crate::repair::ToolCallIds;
use crate::response::ModelResponse;
use crate::response::ResponseBuilder;
use crate::response::intermediate_message;
use crate::response::tool_call_message;

/// `FORK_TOOL_STUB`: each call of the reply only needs an answer so the request stays well-formed.
pub const FORK_TOOL_STUB: &str = "Result omitted from this summary request; the call and its result are kept after the summary.";

/// `buildForkedRequest`: `saved` with `reply` (when its send settled) and `prompt` as the final user
/// turn. The provider continuation state follows the reply when there is one; the shared prefix count
/// keeps an Anthropic message breakpoint on the prefix, so the fork reads the saved request's cache
/// entry and writes none for its suffix. What belongs to the loop's send (the logical send, an
/// escalated output ceiling, a tool choice other than `none`) does not carry over.
pub fn fork_options(saved: &RequestOptions) -> RequestOptions {
    let mut options = saved.clone();
    options.send_group = None;
    // A fork is its own logical request: it shares no ids, deadlines or output state with the send it was saved from.
    options.send_identity = Default::default();
    options.max_output_tokens_override = None;
    options.max_output_tokens_at_most = None;
    options.may_end_empty = false;
    if options.tool_choice.as_deref() != Some("none") {
        options.tool_choice = None;
    }
    // A fork is an optional reuse of the parent's prefix: its cache owner skips it on a cold prefix rather than compact the
    // parent from inside it. A side question sets its own purpose.
    options.tail_purpose = mixdog_core_api::domain::cache_tail::Purpose::SummaryFork;
    options
}

/// `buildForkedRequest`'s request.
pub fn forked_request(saved: &ModelRequest, reply: Option<&ModelResponse>, prompt: &str) -> ModelRequest {
    forked_request_stubbed(saved, reply, prompt, FORK_TOOL_STUB)
}

/// The suffix appended after `kept_messages(saved)`: the settled reply (when any), one stub
/// result per tool call in order, and the final user steering turn.
fn fork_suffix_messages(reply: Option<&ModelResponse>, prompt: &str, tool_stub: &str) -> (Vec<Message>, bool) {
    let mut suffix = Vec::new();
    let reply_message = reply.and_then(|r| if r.tool_calls.is_empty() { intermediate_message(r) } else { Some(tool_call_message(r)) });
    let has_reply = reply_message.is_some();
    if let Some(message) = reply_message {
        let ids = message.assistant_call_ids();
        suffix.push(message.wire());
        for id in ids {
            suffix.push(AgentMessage::tool_text(id, tool_stub, ToolKind::Normal).wire());
        }
    }
    // A user interjection keeps its own turn, so the prefix's last block reaches the provider unchanged.
    suffix.push(AgentMessage::sourced(Source::Steering, prompt).wire());
    (suffix, has_reply)
}

/// [`forked_request`] with the text that answers each tool call of the reply (a side question's own
/// stub, `SIDE_QUESTION_TOOL_STUB`).
pub fn forked_request_stubbed(saved: &ModelRequest, reply: Option<&ModelResponse>, prompt: &str, tool_stub: &str) -> ModelRequest {
    let mut options = fork_options(&saved.options);
    // A saved request may still carry the tail reminder it was sent with: the fork starts from the messages before it.
    let kept = crate::send::kept_messages(saved);
    let (suffix, has_reply) = fork_suffix_messages(reply, prompt, tool_stub);
    if has_reply && let Some(state) = reply.and_then(|r| r.provider_state.as_ref()) {
        options.provider_state = Some(state.clone());
    }
    let mut messages = Vec::with_capacity(kept.len() + suffix.len());
    messages.extend_from_slice(kept);
    messages.extend(suffix);
    if !kept.is_empty() {
        options.shared_cache_prefix_count = Some(kept.len());
    }
    ModelRequest { model: saved.model.clone(), messages, tools: saved.tools.clone(), options }
}

/// Has the summary written at medium effort where the conversation runs above it. Reasoning is most of what a summary
/// costs; the request's own effort stands ahead of the cached prefix, so only an update after the prefix can lower it. It
/// goes after a finished tool batch, on a Claude route measured to keep its cache across one; a refused update is sent again
/// without it by the adapter.
pub fn at_medium_effort(fork: &mut ModelRequest, provider: &str) {
    let Some(before_prompt) = fork.messages.len().checked_sub(2).filter(|at| fork.messages[*at].role == Role::Tool) else { return };
    if !is_anthropic(provider) || !takes_effort_updates(&fork.model) {
        return;
    }
    let Some(projection) = &mut fork.options.effort_projection else { return };
    let running = projection.updates.last_key_value().map_or(&projection.initial_effort, |(_, effort)| effort);
    if matches!(running.as_str(), "high" | "xhigh" | "max") {
        projection.updates.insert(before_prompt, "medium".to_owned());
    }
}

/// `estimateMessagesTokens(messages) + estimateRequestReserveTokens(tools)` of `request`: what the fork
/// weighs against the summary route's window. The request carries no provider-native tool prefix.
pub fn prompt_tokens(request: &ModelRequest, meter: &MessageMeter<'_>) -> u64 {
    meter.wire_messages(&request.messages) + estimate_request_reserve_tokens(&RequestTools { native: &[], defined: &request.tools })
}

/// [`prompt_tokens`] of [`forked_request`] without cloning the saved request's messages, tools, or options.
pub fn forked_prompt_tokens(saved: &ModelRequest, reply: Option<&ModelResponse>, prompt: &str, meter: &MessageMeter<'_>) -> u64 {
    forked_prompt_tokens_stubbed(saved, reply, prompt, FORK_TOOL_STUB, meter)
}

/// [`forked_prompt_tokens`] with a custom tool-result stub text.
pub fn forked_prompt_tokens_stubbed(saved: &ModelRequest, reply: Option<&ModelResponse>, prompt: &str, tool_stub: &str, meter: &MessageMeter<'_>) -> u64 {
    let kept = crate::send::kept_messages(saved);
    let (suffix, _) = fork_suffix_messages(reply, prompt, tool_stub);
    meter.wire_messages(kept) + meter.wire_messages(&suffix) + estimate_request_reserve_tokens(&RequestTools { native: &[], defined: &saved.tools })
}

/// One provider send, folded into the whole response. Responses WebSocket recovery
/// belongs to the provider, just as for the main loop; no second caller retry
/// precedes the isolated summary request when that recovery fails.
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured provider/tool/run failure by value without boxing or changing this API")]
pub async fn send_forked(
    provider: &Arc<dyn ProviderAdapter>,
    request: ModelRequest,
    cancel: &CancellationToken,
) -> Result<Option<ModelResponse>, ProviderError> {
    let model = request.model.clone();
    let Some(attempt) = or_cancelled(cancel, provider.attempt(Arc::new(request))).await else { return Ok(None) };
    let mut stream = attempt?;
    let mut builder = ResponseBuilder::new(&model, ToolCallIds::new(&[])).asked_of(provider.id().as_str(), &model);
    loop {
        let Some(next) = or_cancelled(cancel, stream.next()).await else { return Ok(None) };
        match next {
            None => break,
            Some(Err(error)) => return Err(error),
            Some(Ok(event)) => builder.push(event),
        }
    }
    if !builder.completed() {
        return Err(ProviderError::transport(TransportFault::TruncatedStream, stream.delivery()));
    }
    Ok(Some(builder.finish()))
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::provider::Content;
    use mixdog_core_api::domain::provider::RequestOptions;
    use mixdog_core_api::domain::provider::ToolCall;

    use super::*;

    fn saved() -> ModelRequest {
        let options =
            RequestOptions { send_group: Some("g".into()), max_output_tokens_override: Some(9), tool_choice: Some("auto".into()), ..RequestOptions::default() };
        ModelRequest { model: "m".into(), messages: vec![Message::new(Role::User, Content::Text("hi".into()))], tools: Vec::new(), options }
    }

    #[test]
    fn a_settled_tool_call_reply_is_answered_with_stubs_and_the_prompt_closes_the_request() {
        let reply = ModelResponse {
            content: "looking".into(),
            tool_calls: vec![ToolCall { id: "c1".into(), name: "Read".into(), arguments: serde_json::json!({}), native_type: None }],
            ..ModelResponse::default()
        };
        let fork = forked_request(&saved(), Some(&reply), "summarize");
        let roles: Vec<Role> = fork.messages.iter().map(|m| m.role).collect();
        assert_eq!(roles, vec![Role::User, Role::Assistant, Role::Tool, Role::User]);
        assert_eq!(fork.messages[2].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(fork.options.shared_cache_prefix_count, Some(1));
        assert_eq!(fork.options.send_group, None);
        assert_eq!(fork.options.max_output_tokens_override, None);
        assert_eq!(fork.options.tool_choice, None);
    }

    /// The effort update of a summary fork leaves every byte the live request sent ahead of it as it was, headers and
    /// top-level effort included, on both Claude routes; elsewhere the fork is the one it would be without it.
    #[test]
    fn a_forks_medium_effort_stands_after_every_byte_the_live_request_sent() {
        use mixdog_ai::providers::anthropic::{AnthropicCodec, AnthropicConfig, Flavor, ModelCaps};
        use mixdog_core_api::domain::provider::{EffortProjection, WireCodec};
        use serde_json::{Value, json};

        let call = |id: &str| ToolCall { id: id.into(), name: "Read".into(), arguments: json!({ "path": id }), native_type: None };
        let live = |model: &str, updates: Vec<(usize, &str)>| {
            let mut asked = Message::new(Role::Assistant, Content::Text("".into()));
            asked.tool_calls = vec![call("c1")];
            let projection =
                EffortProjection { initial_effort: "xhigh".into(), updates: updates.into_iter().map(|(at, effort)| (at, effort.to_owned())).collect() };
            ModelRequest {
                model: model.into(),
                messages: vec![
                    Message::new(Role::User, Content::Text("go".into())),
                    asked,
                    AgentMessage::tool_text("c1", "file", ToolKind::Normal).wire(),
                    Message::new(Role::User, Content::Text("and then".into())),
                ],
                tools: Vec::new(),
                options: RequestOptions { effort: Some("xhigh".into()), effort_projection: Some(projection), ..RequestOptions::default() },
            }
        };
        let batch = ModelResponse { tool_calls: vec![call("c2"), call("c3")], ..ModelResponse::default() };
        const OPUS: &str = "claude-opus-5-5";
        for (provider, flavor) in [("anthropic", Flavor::ApiKey), ("anthropic-oauth", Flavor::OAuth)] {
            let caps = ModelCaps {
                adaptive_thinking: true,
                effort_levels: ["low", "medium", "high", "xhigh"].map(String::from).to_vec(),
                max_output_tokens: Some(64_000),
                ..ModelCaps::default()
            };
            let codec = AnthropicCodec::new(flavor, AnthropicConfig::new(Arc::new(move |_: &str| Some(caps.clone()))));
            // The frame ahead of the messages with the headers, and the messages, without the breakpoints the cache does not read.
            let sent = |request: &ModelRequest| {
                let wire = codec.encode(request).expect("encodes");
                let mut body: Value = serde_json::from_slice(&wire.body).expect("a JSON body");
                let mut marked = Vec::new();
                for (at, message) in body["messages"].as_array_mut().expect("messages").iter_mut().enumerate() {
                    for block in message["content"].as_array_mut().into_iter().flatten() {
                        if block.as_object_mut().expect("a block").shift_remove("cache_control").is_some() {
                            marked.push(at);
                        }
                    }
                }
                let messages = body.as_object_mut().expect("a body").shift_remove("messages").expect("messages");
                (format!("{:?} {body}", wire.headers), messages, marked)
            };
            for updates in [vec![], vec![(2, "high")]] {
                let saved = live(OPUS, updates);
                let plain = forked_request(&saved, Some(&batch), "summarize");
                let mut fork = plain.clone();
                at_medium_effort(&mut fork, provider);
                let ((frame, was, _), (forked_frame, now, marked)) = (sent(&saved), sent(&fork));
                assert_eq!(frame, forked_frame, "{provider}: nothing ahead of the messages moves");
                let (was_text, now_text) = (was.to_string(), now.to_string());
                assert!(now_text.starts_with(was_text.strip_suffix(']').unwrap()), "{provider}: {was_text} is not a prefix of {now_text}");
                assert_eq!(marked, sent(&plain).2, "{provider}: the breakpoint stays on the prefix");
                let now = now.as_array().unwrap();
                assert_eq!(now[now.len() - 2], json!({ "role": "system", "content": [], "output_config": { "effort": "medium" } }), "{provider}");
                assert!(now[now.len() - 1].to_string().contains("summarize") && now[now.len() - 3].to_string().contains("c3"), "{provider}: {now_text}");
            }
            let text = ModelResponse { content: "done".into(), ..ModelResponse::default() };
            for (saved, reply) in [
                (live(OPUS, vec![(3, "low")]), &batch),
                (live(OPUS, vec![]), &text),
                (live("claude-nova-6-1", vec![]), &batch),
                (live("claude-haiku-5", vec![]), &batch),
            ] {
                let plain = forked_request(&saved, Some(reply), "summarize");
                let mut fork = plain.clone();
                at_medium_effort(&mut fork, provider);
                assert_eq!(fork, plain, "{provider}");
            }
        }
        let plain = forked_request(&live(OPUS, vec![]), Some(&batch), "summarize");
        let mut fork = plain.clone();
        at_medium_effort(&mut fork, "openai");
        assert_eq!(fork, plain);
    }

    /// The store keeps the request as sent, its tail reminder included: its fork is the fork of the request without it.
    #[test]
    fn a_sent_request_forks_as_the_request_without_its_tail_reminder() {
        let reply = ModelResponse { content: "done".into(), ..ModelResponse::default() };
        let sent = crate::send::with_tail_reminder(&saved(), Some("remember"));
        assert_eq!(sent.messages.len(), 2, "the reminder rides last");
        assert_eq!(crate::send::kept_messages(&sent), &saved().messages[..]);
        for reply in [None, Some(&reply)] {
            assert_eq!(forked_request(&sent, reply, "summarize"), forked_request(&crate::send::without_tail_reminder(&sent), reply, "summarize"));
        }
    }

    /// A fork (a compaction, a side question on its own transport scope) keys the Codex prompt cache as the request it
    /// forks: the same `prompt_cache_key`, which the HTTP `session-id` repeats, under the same thread; only its send is new.
    #[test]
    fn a_fork_keys_the_codex_cache_as_the_request_it_forks() {
        use mixdog_ai::providers::openai::cache_key::{Prefix, codex_prompt_cache_key};
        let thread = mixdog_core_api::domain::provider::RequestThread { id: "sess_w1".into(), window: 0, turn: None, turn_started_at_ms: None };
        let prefix = Prefix { model: "gpt-5.4", instructions: "Be concise.", tools: &[], effort: None, service_tier: None };
        let key = |options: &RequestOptions| codex_prompt_cache_key(options, &|_| None, &prefix);
        for cache_session_id in [None, Some("sess_lead:worker".to_owned())] {
            let mut parent = saved();
            parent.options.session_id = Some("sess_w1".into());
            parent.options.thread = Some(thread.clone());
            parent.options.cache_session_id = cache_session_id;
            let mut fork = forked_request(&parent, None, "summarize");
            fork.options.request_kind = Some("compaction".into());
            fork.options.transport_scope = Some("sess_w1#side:1".into());
            assert_eq!(key(&fork.options), key(&parent.options));
            assert_eq!(fork.options.thread, parent.options.thread);
            assert!(!fork.options.send_identity.same_send(&parent.options.send_identity));
        }
    }

    #[test]
    fn a_request_with_no_settled_reply_forks_to_its_messages_and_the_prompt() {
        let fork = forked_request(&saved(), None, "summarize");
        assert_eq!(fork.messages.len(), 2);
    }

    /// An adapter that counts and records the attempts it is given, optionally declaring a vision route.
    struct Counting {
        inner: mixdog_core_api::domain::mock::MockProvider,
        attempts: std::sync::atomic::AtomicU32,
        seen: std::sync::Mutex<Vec<Arc<ModelRequest>>>,
        route: Option<mixdog_image_egress::route::RouteFacts>,
    }

    #[async_trait::async_trait]
    impl ProviderAdapter for Counting {
        fn release_send(&self, _group: &str) {}
        fn id(&self) -> &mixdog_protocol::ProviderId {
            self.inner.id()
        }
        fn codec(&self) -> &dyn mixdog_core_api::domain::provider::WireCodec {
            self.inner.codec()
        }
        fn retry_policy(&self) -> &mixdog_core_api::domain::retry::RetryPolicy {
            self.inner.retry_policy()
        }
        fn keepalive(&self) -> &mixdog_core_api::domain::keepalive::KeepaliveSchedule {
            self.inner.keepalive()
        }
        async fn image_route(&self, request: &ModelRequest) -> mixdog_image_egress::route::RouteFacts {
            match &self.route {
                Some(route) => route.clone(),
                None => self.inner.image_route(request).await,
            }
        }
        async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn mixdog_core_api::domain::provider::ModelStream>, ProviderError> {
            self.attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.seen.lock().unwrap().push(request.clone());
            self.inner.attempt(request).await
        }
    }

    /// Side questions and compaction forks send through `send_forked`, one `attempt` of the registered provider, which is
    /// under the egress guard: a route declaring no vision omits images before the adapter is asked, while a seeing route
    /// refuses an unreadable image naming nothing as sent before the adapter is asked.
    #[tokio::test]
    async fn a_forks_image_is_omitted_on_a_blind_route_and_an_unreadable_one_is_refused_on_a_seeing_route() {
        use base64::Engine as _;
        use mixdog_core_api::domain::prepared_request::OMITTED_IMAGE;
        use mixdog_core_api::domain::provider::ContentPart;
        use mixdog_image_egress::route::{RouteFacts, Vision, WireBranch};
        let heic = base64::engine::general_purpose::STANDARD.encode(b"\0\0\0\x18ftypheic\0\0\0\0mif1heic");
        let image = ContentPart::Image(mixdog_core_api::domain::provider::ImageSource::Base64 {
            data: heic,
            mime_type: "image/heic".into(),
            width: None,
            height: None,
        });
        let mut request = saved();
        request.messages = vec![Message::new(Role::User, Content::Parts(vec![image]))];
        let fork = forked_request(&request, None, "summarize");

        let no_vision = Arc::new(Counting {
            inner: mixdog_core_api::domain::mock::MockProvider::new([]),
            attempts: Default::default(),
            seen: Default::default(),
            route: None,
        });
        let provider: Arc<dyn ProviderAdapter> = mixdog_ai::registry::egress::EgressGuard::wrap(no_vision.clone());
        let _ = send_forked(&provider, fork.clone(), &CancellationToken::new()).await;
        assert_eq!(no_vision.attempts.load(std::sync::atomic::Ordering::Relaxed), 1);
        let sent = no_vision.seen.lock().unwrap().last().cloned().expect("omitted fork reached adapter");
        assert_eq!(sent.messages[0].content, Content::Parts(vec![ContentPart::Text(OMITTED_IMAGE.into(), None)]));

        let seeing = Arc::new(Counting {
            inner: mixdog_core_api::domain::mock::MockProvider::new([]),
            attempts: Default::default(),
            seen: Default::default(),
            route: Some(RouteFacts::declared("https://api.anthropic.com/v1/messages", "claude-test", WireBranch::AnthropicMessages, Vision::Yes)),
        });
        let provider: Arc<dyn ProviderAdapter> = mixdog_ai::registry::egress::EgressGuard::wrap(seeing.clone());
        let error = send_forked(&provider, fork, &CancellationToken::new()).await.unwrap_err();
        assert!(error.message.starts_with("Nothing was sent."), "{}", error.message);
        assert!(!error.message.contains("/compact"), "never prescribe /compact: {}", error.message);
        assert_eq!(seeing.attempts.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    /// Defect caught: zero-clone `forked_prompt_tokens` must agree identically with
    /// `prompt_tokens(&forked_request(...))` across plain messages, tail reminders, tool-call
    /// replies with stubs, media/images, tool schemas, and provider replay metadata.
    #[test]
    fn forked_prompt_tokens_matches_prompt_tokens_of_forked_request_across_message_shapes() {
        use crate::compact::estimate::{MediaMeter, PartMeter};
        use mixdog_core_api::domain::provider::{ContentPart, ImageSource, ProviderReplay, ToolDefinition};
        use mixdog_protocol::ProviderId;

        struct FixedMedia;
        impl MediaMeter for FixedMedia {
            fn part(&self, part: &ContentPart) -> PartMeter {
                match part {
                    ContentPart::Image(_) => PartMeter { text: "[image 800x600]".into(), tokens: 640 },
                    _ => PartMeter { text: String::new(), tokens: 0 },
                }
            }
        }

        let owner = ProviderId::from("anthropic");
        let meter = MessageMeter { media: &FixedMedia, replay_owner: &owner };

        let mut assistant_with_replay = Message::new(Role::Assistant, Content::Text("thinking through it".into()));
        assistant_with_replay.tool_calls =
            vec![ToolCall { id: "c0".into(), name: "read".into(), arguments: serde_json::json!({ "path": "src/lib.rs" }), native_type: None }];
        assistant_with_replay.push_replay(ProviderReplay {
            owner: owner.clone(),
            items: serde_json::json!([
                { "type": "thinking", "thinking": "checking tokens", "signature": "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/_=" }
            ]),
        });
        assistant_with_replay.thinking_blocks = Some(serde_json::json!([{ "type": "thinking", "thinking": "checking" }]));
        assistant_with_replay.assistant_blocks = Some(serde_json::json!([
            { "type": "image", "source": { "type": "base64", "data": "AAAA" }, "width": 800, "height": 600 }
        ]));

        let mut tool_result = Message::new(Role::Tool, Content::Text("fn main() {}".into()));
        tool_result.tool_call_id = Some("c0".into());

        let media_user = Message::new(
            Role::User,
            Content::Parts(vec![
                ContentPart::Text("inspect this screenshot".into(), None),
                ContentPart::Image(ImageSource::Base64 { data: "AAAA".into(), mime_type: "image/png".into(), width: Some(800), height: Some(600) }),
            ]),
        );

        let base = ModelRequest {
            model: "claude-opus-4-7".into(),
            messages: vec![Message::new(Role::User, Content::Text("hello".into())), assistant_with_replay, tool_result, media_user],
            tools: vec![ToolDefinition {
                name: "read".into(),
                description: "Read a file".into(),
                input_schema: serde_json::json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
                defer_loading: false,
                freeform: None,
            }],
            options: saved().options,
        };
        let with_reminder = crate::send::with_tail_reminder(&base, Some("<system-reminder>stay concise</system-reminder>"));

        let plain_reply = ModelResponse { content: "plain answer".into(), ..ModelResponse::default() };
        let tool_reply = ModelResponse {
            content: "calling two tools".into(),
            tool_calls: vec![
                ToolCall { id: "c1".into(), name: "read".into(), arguments: serde_json::json!({ "path": "a.rs" }), native_type: None },
                ToolCall { id: "c2".into(), name: "read".into(), arguments: serde_json::json!({ "path": "b.rs" }), native_type: None },
            ],
            ..ModelResponse::default()
        };

        for request in [&base, &with_reminder] {
            for reply in [None, Some(&plain_reply), Some(&tool_reply)] {
                let expected = prompt_tokens(&forked_request(request, reply, "summarize now"), &meter);
                let actual = forked_prompt_tokens(request, reply, "summarize now", &meter);
                assert_eq!(actual, expected, "forked_prompt_tokens parity");

                let custom_expected = prompt_tokens(&forked_request_stubbed(request, reply, "side question", "custom stub"), &meter);
                let custom_actual = forked_prompt_tokens_stubbed(request, reply, "side question", "custom stub", &meter);
                assert_eq!(custom_actual, custom_expected, "forked_prompt_tokens_stubbed parity");
            }
        }
    }
}
