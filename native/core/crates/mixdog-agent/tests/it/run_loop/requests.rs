//! What a request carries: images, send groups, replay repair, effort projection, step judgment and snapshots.

use super::*;

struct Refs;

#[async_trait]
impl mixdog_agent::attachments::AttachmentText for Refs {
    async fn text_of(&self, part: &mixdog_core_api::domain::provider::ContentPart) -> Result<Option<String>, Box<ProviderError>> {
        use mixdog_core_api::domain::provider::BinarySource;
        use mixdog_core_api::domain::provider::ContentPart;
        Ok(match part {
            ContentPart::File { source: BinarySource::AttachmentRef(r), filename, .. } if r == "text-ref" => {
                Some(format!("<file name=\"{}\">\nbody\n</file>", filename.as_deref().unwrap_or("")))
            }
            _ => None,
        })
    }
}

/// Resolves only when the test releases it, and says when it was entered.
struct GatedJudge {
    entered: std::sync::atomic::AtomicBool,
    gate: tokio::sync::Notify,
}

#[async_trait]
impl mixdog_agent::step_effort::StepEffortJudge for GatedJudge {
    async fn judge(&self, input: mixdog_agent::step_effort::StepInput) -> Option<mixdog_agent::step_effort::StepResult> {
        assert_eq!(input.request, "do it");
        assert_eq!(input.step, 1);
        assert_eq!(input.calls[0].name, "echo");
        assert!(input.calls[0].result.starts_with("echo:"));
        self.entered.store(true, Ordering::SeqCst);
        self.gate.notified().await;
        Some(mixdog_agent::step_effort::StepResult { level: None, effort: Some("high".into()) })
    }
}

/// Never answers.
struct SilentJudge;

#[async_trait]
impl mixdog_agent::step_effort::StepEffortJudge for SilentJudge {
    async fn judge(&self, _input: mixdog_agent::step_effort::StepInput) -> Option<mixdog_agent::step_effort::StepResult> {
        std::future::pending().await
    }
}

struct SideTap(Arc<SideLog>);

impl mixdog_agent::env::SendTap for SideTap {
    fn begin(&self, request: &mixdog_core_api::domain::provider::ModelRequest) -> Box<dyn mixdog_agent::env::SendTicket> {
        self.0.0.lock().unwrap().push(format!("begin:{}", request.messages.len()));
        Box::new(SideTicket(self.0.clone()))
    }
}

/// The session's tools as each request boundary finds them, one set per request.
struct SwapMcp(std::sync::Mutex<std::collections::VecDeque<mixdog_agent::tools::ToolSet>>);

#[async_trait::async_trait]
impl mixdog_agent::env::McpCatalog for SwapMcp {
    async fn refresh(&self) {}

    async fn tools(&self) -> Result<Option<mixdog_agent::tools::ToolSet>, String> {
        Ok(self.0.lock().unwrap().pop_front())
    }
}

/// The deferred snapshot of the session adds a discovered catalog tool.
struct SnapshotMcp;

#[async_trait::async_trait]
impl mixdog_agent::env::McpCatalog for SnapshotMcp {
    async fn refresh(&self) {}

    async fn snapshot(
        &self,
        mut tools: Vec<mixdog_core_api::domain::provider::ToolDefinition>,
        messages: &[AgentMessage],
    ) -> Result<Vec<mixdog_core_api::domain::provider::ToolDefinition>, String> {
        assert!(!messages.is_empty(), "the snapshot reads the transcript the request is built from");
        tools.push(mixdog_core_api::domain::provider::ToolDefinition {
            name: "office".into(),
            description: "Create a document.".into(),
            input_schema: json!({"type": "object"}),
            defer_loading: true,
            freeform: None,
        });
        Ok(tools)
    }
}

/// What throws inside Node's `prepareProviderRequest` fails the request, with the error's own text.
struct FailingMcp;

#[async_trait::async_trait]
impl mixdog_agent::env::McpCatalog for FailingMcp {
    async fn refresh(&self) {}

    async fn snapshot(
        &self,
        _: Vec<mixdog_core_api::domain::provider::ToolDefinition>,
        _: &[AgentMessage],
    ) -> Result<Vec<mixdog_core_api::domain::provider::ToolDefinition>, String> {
        Err("provider tool snapshot: selected tool identity mismatch".into())
    }
}

// ---------------------------------------------------------------------------
// Golden transcripts recorded from the Node loop (fixtures/agent/record.mjs)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_stored_text_reference_reaches_the_request_as_its_text_and_stays_a_reference_in_history() {
    use mixdog_core_api::domain::provider::BinarySource;
    use mixdog_core_api::domain::provider::ContentPart;
    let h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    use mixdog_core_api::domain::provider::TextAttachment;
    let reference = |r: &str, text: Option<TextAttachment>| ContentPart::File {
        source: BinarySource::AttachmentRef(r.into()),
        mime_type: "text/markdown".into(),
        filename: Some("notes.md".into()),
        text,
    };
    let text_ref = reference("text-ref", Some(TextAttachment { kind: Some("file".into()) }));
    let image_ref = reference("image-ref", None);
    let prompt = AgentMessage::user_content(Content::Parts(vec![ContentPart::Text("see".into(), None), text_ref, image_ref.clone()]));
    let mut cfg = config();
    cfg.attachments = Some(Arc::new(Refs));
    let output = finish(h.run(cfg, vec![], vec![prompt])).await;
    let sent = &h.provider.requests()[0].messages[0].content;
    assert_eq!(
        sent,
        &Content::Parts(vec![ContentPart::Text("see".into(), None), ContentPart::Text("<file name=\"notes.md\">\nbody\n</file>".into(), None), image_ref,])
    );
    assert!(matches!(&output.transcript[0].message.content, Content::Parts(p) if matches!(p[1], ContentPart::File { .. })));
}

#[tokio::test]
async fn an_image_the_person_chose_to_continue_without_leaves_the_request_and_stays_in_the_transcript() {
    use mixdog_core_api::domain::image_overlay::ImageOverlay;
    use mixdog_core_api::domain::image_overlay::PartKey;
    use mixdog_core_api::domain::provider::ContentPart;
    use mixdog_core_api::domain::provider::ImageSource;
    let h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let mut prompt = AgentMessage::user_content(Content::Parts(vec![ContentPart::Text("look".into(), None), ContentPart::Image(ImageSource::Url("u".into()))]));
    prompt.message_id = Some("m0".into());
    let mut overlay = ImageOverlay::default();
    overlay.omit(PartKey { message_id: "m0".into(), part: 1 });
    let mut cfg = config();
    cfg.image_overlay = Some(Arc::new(move || Ok(overlay.clone())));
    let output = finish(h.run(cfg, vec![], vec![prompt])).await;
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].messages[0].content, Content::Parts(vec![ContentPart::Text("look".into(), None)]));
    assert!(
        matches!(&output.transcript[0].message.content, Content::Parts(p) if p.len() == 2 && matches!(p[1], ContentPart::Image(_))),
        "the transcript keeps the original"
    );
}

#[tokio::test]
async fn image_choices_that_cannot_be_read_refuse_the_send_before_anything_is_sent() {
    let h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let mut cfg = config();
    cfg.image_overlay = Some(Arc::new(|| Err("the file is damaged".to_owned())));
    let failure = h.run(cfg, vec![], vec![AgentMessage::user("go")]).run().await.expect_err("refused");
    let AgentError::Provider(error) = &failure.error else { panic!("a provider-shaped refusal: {:?}", failure.error) };
    assert_eq!(error.delivery, DeliveryState::NotSent);
    assert!(error.message.starts_with("Nothing was sent.") && error.message.contains("Start again from your last message"), "{}", error.message);
    assert!(!error.message.contains("damaged"), "the reader's own wording stays out of the sentence: {}", error.message);
    assert!(h.provider.requests().is_empty());
}

#[tokio::test]
async fn a_message_recorded_without_an_id_is_sent_under_the_id_its_image_choices_use() {
    let h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let mut cfg = config();
    cfg.image_overlay = Some(Arc::new(|| Ok(mixdog_core_api::domain::image_overlay::ImageOverlay::default())));
    let _ = finish(h.run(cfg, vec![], vec![AgentMessage::user("go")])).await;
    let requests = h.provider.requests();
    let ids: Vec<Option<String>> = requests[0].messages.iter().map(|m| m.message_id.clone()).collect();
    assert!(ids.contains(&Some(mixdog_core_api::domain::image_overlay::stable_message_id(None, 0))), "{ids:?}");
}

#[tokio::test]
async fn an_image_the_provider_rejects_is_never_removed_and_replayed_the_failure_surfaces_with_one_send() {
    use mixdog_core_api::domain::provider::ContentPart;
    use mixdog_core_api::domain::provider::ImageSource;
    let h = Harness::new(vec![rejection(ErrorKind::ImageRejected, None), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let prompt = AgentMessage::user_content(Content::Parts(vec![ContentPart::Text("look".into(), None), ContentPart::Image(ImageSource::Url("u".into()))]));
    let failure = h.run(config(), vec![], vec![prompt]).run().await.expect_err("the provider's rejection surfaces");
    let AgentError::Provider(error) = &failure.error else { panic!("a provider failure: {:?}", failure.error) };
    assert_eq!(error.kind, ErrorKind::ImageRejected);
    // No second request with the image removed or replaced by text.
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 1);
    assert!(matches!(&requests[0].messages[0].content, Content::Parts(p) if p.len() == 2 && matches!(p[1], ContentPart::Image(_))));
}

#[tokio::test]
async fn a_retried_send_keeps_one_group_and_settles_nothing_on_success() {
    let h = Harness::new(vec![overloaded(), overloaded(), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    let groups = h.provider.groups();
    assert_eq!(groups.len(), 3);
    assert!(groups[0].is_some() && groups.iter().all(|g| *g == groups[0]), "{groups:?}");
    // The provider's own accounting folds the group into one row with `attempts` on success.
    assert!(h.provider.settled().is_empty());
}

#[tokio::test]
async fn a_request_changing_replay_settles_the_old_group_and_starts_a_new_one() {
    use mixdog_core_api::domain::provider::SendEnd;
    let h = Harness::new(vec![rejection(ErrorKind::ReplayRejected, None), overloaded(), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let mut assistant = AgentMessage::assistant("t", Vec::new());
    assistant.message.assistant_blocks = Some(json!([{"type": "thinking", "thinking": "x"}, {"type": "text", "text": "t"}]));
    finish(h.run(config(), vec![], vec![AgentMessage::user("a"), assistant, AgentMessage::user("b")])).await;
    let groups = h.provider.groups();
    assert_eq!(groups.len(), 3);
    assert_ne!(groups[0], groups[1]);
    assert_eq!(groups[1], groups[2], "the decider's retry keeps the group");
    assert_eq!(h.provider.settled(), [(groups[0].clone().unwrap(), SendEnd::Surfaced)]);
}

#[tokio::test]
async fn a_surfaced_failure_settles_its_group_before_the_error_returns() {
    use mixdog_core_api::domain::provider::SendEnd;
    let h = Harness::new(vec![rejection(ErrorKind::InvalidRequest, None)]);
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("surfaced");
    assert!(matches!(failure.error, AgentError::Provider(_)));
    let groups = h.provider.groups();
    assert_eq!(h.provider.settled(), [(groups[0].clone().unwrap(), SendEnd::Surfaced)]);
}

#[tokio::test]
async fn an_aborted_turn_leaves_no_open_group() {
    use mixdog_core_api::domain::provider::SendEnd;
    let h = Harness::new(vec![turn(vec![text("a"), Step::Hang])]);
    let cancel = h.cancel.clone();
    let task = tokio::spawn(h.run(config(), vec![], vec![AgentMessage::user("go")]).run());
    while h.provider.requests().is_empty() {
        tokio::task::yield_now().await;
    }
    cancel.cancel();
    let failure = task.await.unwrap().expect_err("aborted");
    assert!(matches!(failure.error, AgentError::Aborted));
    let groups = h.provider.groups();
    assert_eq!(h.provider.settled(), [(groups[0].clone().unwrap(), SendEnd::Cancelled)]);
}

#[tokio::test]
async fn a_dropped_turn_settles_its_group_as_cancelled() {
    use mixdog_core_api::domain::provider::SendEnd;
    let h = Harness::new(vec![turn(vec![text("a"), Step::Hang])]);
    let task = tokio::spawn(h.run(config(), vec![], vec![AgentMessage::user("go")]).run());
    while h.provider.requests().is_empty() {
        tokio::task::yield_now().await;
    }
    task.abort();
    let _ = task.await;
    while h.provider.settled().is_empty() {
        tokio::task::yield_now().await;
    }
    let groups = h.provider.groups();
    assert_eq!(h.provider.settled(), [(groups[0].clone().unwrap(), SendEnd::Cancelled)]);
}

/// The turn's future is dropped where no Tokio runtime is entered: the group's hold on what other sends wait for is let go
/// by the guard itself, which needs no runtime.
#[test]
fn a_turn_dropped_outside_a_runtime_lets_go_of_its_group() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let h = Harness::new(vec![turn(vec![text("a"), Step::Hang])]);
    let mut run = Box::pin(h.run(config(), vec![], vec![AgentMessage::user("go")]).run());
    runtime.block_on(async {
        while h.provider.requests().is_empty() {
            std::future::poll_fn(|cx| {
                let _ = std::future::Future::poll(run.as_mut(), cx);
                std::task::Poll::Ready(())
            })
            .await;
            tokio::task::yield_now().await;
        }
    });
    assert!(h.provider.released.lock().unwrap().is_empty(), "the send is still in flight");
    drop(run);
    let groups = h.provider.groups();
    assert_eq!(*h.provider.released.lock().unwrap(), [groups[0].clone().unwrap()]);
}

#[tokio::test]
async fn a_rejected_replay_is_dropped_from_the_newest_assistant_turn() {
    let h = Harness::new(vec![rejection(ErrorKind::ReplayRejected, None), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let mut assistant = AgentMessage::assistant("t", Vec::new());
    assistant.message.assistant_blocks = Some(json!([
        {"type": "thinking", "thinking": "x"},
        {"type": "text", "text": "t"},
    ]));
    let messages = vec![AgentMessage::user("a"), assistant, AgentMessage::user("b")];
    let output = finish(h.run(config(), vec![], messages)).await;
    assert_eq!(output.transcript[1].message.assistant_blocks, Some(json!([{"type": "text", "text": "t"}])));
    assert_eq!(h.provider.requests().len(), 2);
    let replaced = h.sink.replaced.lock().unwrap();
    assert_eq!(replaced.len(), 1, "the repair is persisted");
    assert_eq!(replaced[0].1, Rewrite::default(), "a repair drops nothing");
}

fn reasoned(served: Option<(&str, &str)>) -> AgentMessage {
    let mut assistant = AgentMessage::assistant("t", Vec::new());
    assistant.message.push_replay(mixdog_core_api::domain::provider::ProviderReplay {
        owner: "openai".into(),
        items: json!([{"type": "reasoning", "encrypted_content": "e"}, {"type": "message", "content": []}]),
    });
    assistant.provider_metadata = served.map(|(provider, model)| json!({"servedBy": {"provider": provider, "model": model}}));
    assistant
}

/// Encrypted reasoning another key made is refused: first the turns that do not say who served them lose theirs, and only a
/// second refusal costs the reasoning this provider gave. What another provider gave is not touched.
#[tokio::test]
async fn refused_encrypted_reasoning_is_dropped_and_the_conversation_goes_on() {
    let refused = || rejection(ErrorKind::ReplayRejected, Some("invalid_encrypted_content"));
    let own = Harness::new(Vec::new()).provider.id().as_str().to_owned();
    let encrypted =
        |message: &AgentMessage| message.message.provider_replay().iter().filter_map(|r| r.items.as_array()).flatten().any(|item| item["type"] == "reasoning");
    for (refusals, kept) in [(1, [false, true, true]), (2, [false, false, true])] {
        let mut attempts: Vec<Attempt> = (0..refusals).map(|_| refused()).collect();
        attempts.push(turn(vec![text("ok"), done(StopReason::EndTurn)]));
        let h = Harness::new(attempts);
        let turns = [None, Some((own.as_str(), "m")), Some(("elsewhere", "m"))].map(reasoned);
        let mut messages = Vec::new();
        for assistant in turns {
            messages.extend([AgentMessage::user("a"), assistant]);
        }
        messages.push(AgentMessage::user("b"));
        let output = finish(h.run(config(), vec![], messages)).await;
        assert_eq!(output.response.content, "ok");
        assert_eq!(h.provider.requests().len(), refusals + 1);
        assert_eq!([1, 3, 5].map(|at| encrypted(&output.transcript[at])), kept, "{refusals} refusals");
        assert_eq!(output.transcript[1].message.provider_replay()[0].items, json!([{"type": "message", "content": []}]), "the rest is still replayed");
    }
}

/// What the refused request left out as another side's is not the cause and stays stored: a turn whose account names another
/// provider, and one another model family of this provider served.
#[tokio::test]
async fn refused_reasoning_costs_no_turn_that_was_not_sent() {
    let refused = || rejection(ErrorKind::ReplayRejected, Some("invalid_encrypted_content"));
    let h = Harness::new(vec![refused(), refused(), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let own = h.provider.id().as_str().to_owned();
    let mut signed_in = reasoned(None);
    signed_in.provider_metadata = Some(json!({"accountRouting": {"provider": "openai-oauth", "accountId": "a"}}));
    let mut messages = Vec::new();
    for assistant in [signed_in, reasoned(Some((&own, "elsewise-1"))), reasoned(None), reasoned(Some((&own, "m")))] {
        messages.extend([AgentMessage::user("a"), assistant]);
    }
    messages.push(AgentMessage::user("b"));
    let output = finish(h.run(config(), vec![], messages)).await;
    assert_eq!(output.response.content, "ok");
    assert_eq!(h.provider.requests().len(), 3, "each refusal costs one repair");
    let kept = [1, 3, 5, 7].map(|at| output.transcript[at].message.provider_replay()[0].items.to_string().contains("encrypted_content"));
    assert_eq!(kept, [true, true, false, false]);
}

/// A turn that recorded reasoning says which provider and model it is the reasoning of.
#[tokio::test]
async fn a_turn_with_recorded_reasoning_says_who_served_it() {
    let replay = Step::Event(mixdog_core_api::domain::provider::StreamEvent::ReasoningReplay(mixdog_core_api::domain::provider::ProviderReplay {
        owner: "openai".into(),
        items: json!([{"type": "reasoning", "encrypted_content": "e"}]),
    }));
    let h = Harness::new(vec![turn(vec![replay, text("ok"), done(StopReason::EndTurn)])]);
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("a")])).await;
    let answer = mixdog_agent::response::intermediate_message(&output.response).expect("the row the turn is stored as");
    let served = answer.wire().served_by.expect("the stamp");
    assert_eq!((served.provider.as_str(), served.model.as_str()), (h.provider.id().as_str(), h.provider.requests()[0].model.as_str()));
}

/// The thinking a rejection strips from a turn an earlier send of this run carried is a rewrite the prefix guard is told
/// of: the repaired request is sent, not refused as a mutated history.
#[tokio::test]
async fn a_replay_rejected_after_a_settled_send_is_repaired_and_sent() {
    let h = Harness::new(vec![
        turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]),
        rejection(ErrorKind::ReplayRejected, None),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let mut assistant = AgentMessage::assistant("t", Vec::new());
    assistant.message.assistant_blocks = Some(json!([{"type": "thinking", "thinking": "x"}, {"type": "text", "text": "t"}]));
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("a"), assistant, AgentMessage::user("b")])).await;
    assert_eq!(output.response.content, "ok");
    let requests = h.provider.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].messages[1].assistant_blocks, Some(json!([{"type": "text", "text": "t"}])));
}

#[tokio::test]
async fn a_rejected_tool_schema_drops_the_tool_and_refuses_later_calls() {
    let Attempt::Reject(mut schema) = rejection(ErrorKind::ToolSchemaRejected, None) else { unreachable!() };
    schema.rejected_tool = Some("echo".into());
    let h = Harness::new(vec![
        Attempt::Reject(schema),
        turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    let requests = h.provider.requests();
    assert_eq!(requests[0].tools.len(), 1);
    assert!(requests[1].tools.is_empty());
    assert!(dump(&output.transcript)[2].starts_with(
        "tool#c1(Error):Error: tool \"echo\" is unavailable with the current model: the provider rejected its input schema at / (the provider rejected it with HTTP 400: bad request)"
    ));
}

/// Where a send does not say which wire it went out on, a refused tool is told with the wire pinned for the run's route, and with
/// none where the pin is another route's.
#[tokio::test]
async fn a_refused_tool_is_told_with_the_wire_its_own_route_is_pinned_to() {
    let mut told = Vec::new();
    for (provider, model) in [(None, None), (Some("left"), None), (None, Some("left"))] {
        let Attempt::Reject(mut schema) = rejection(ErrorKind::ToolSchemaRejected, None) else { unreachable!() };
        schema.rejected_tool = Some("echo".into());
        let h = Harness::new(vec![Attempt::Reject(schema), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let wires = Arc::new(Mutex::new(Vec::new()));
        let heard = wires.clone();
        let mut cfg = config();
        cfg.options.wire_pin = Some(mixdog_core_api::domain::provider::WirePin {
            provider: provider.unwrap_or("scripted").into(),
            model: model.unwrap_or(&cfg.model).into(),
            wire: "chat".into(),
            reroute: None,
        });
        cfg.tool_dropped = Some(Arc::new(move |dropped| heard.lock().unwrap().push(dropped.wire.clone())));
        finish(h.run(cfg, vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
        told.extend(wires.lock().unwrap().drain(..));
    }
    assert_eq!(told, [Some("chat".to_owned()), None, None]);
}

#[tokio::test]
async fn each_request_carries_the_effort_projection_of_its_transcript() {
    use mixdog_agent::effort::EffortMode;
    use mixdog_agent::effort::EffortRoute;
    use mixdog_agent::effort::EffortSnapshot;
    use mixdog_agent::effort::EffortWiring;
    let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let adapter = Arc::new(RecordingEffort { provider: h.provider.clone(), seen: Mutex::new(Vec::new()) });
    let snap = |effort: &str| EffortSnapshot {
        provider: "openai".into(),
        model: "gpt-6-1".into(),
        mode: EffortMode::Responses,
        initial_effort: "low".into(),
        effort: effort.into(),
        judged: false,
    };
    let mut first = AgentMessage::user("earlier");
    first.effort = Some(snap("low"));
    let mut second = AgentMessage::user("go");
    second.effort = Some(snap("high"));
    let messages = vec![first, AgentMessage::assistant("a", Vec::new()), second];
    let mut cfg = config();
    cfg.effort = Some(EffortWiring {
        route: EffortRoute {
            provider: "openai".into(),
            model: "gpt-6.1".into(),
            mode: Some(EffortMode::Responses),
            allowed: ["low", "medium", "high"].map(String::from).to_vec(),
            seed: None,
            wire: Arc::new(|e| Some(e.to_owned())),
        },
        adapter: adapter.clone(),
    });
    finish(h.run(cfg, vec![Echo::tool()], messages)).await;
    let seen = adapter.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    for projection in &seen {
        let projection = projection.as_ref().expect("projection");
        assert_eq!(projection.initial_effort, "low");
        assert_eq!(projection.updates.iter().collect::<Vec<_>>(), [(&2, &"high".to_owned())]);
    }
}

/// A Messages route's request carries its projection itself, so a fork, a side question or a cache warm of the saved request
/// lowers the history as the turn did; a Responses route's request carries none (its adapter takes it with each attempt).
#[tokio::test]
async fn a_messages_request_carries_its_effort_projection_and_a_responses_one_does_not() {
    use mixdog_agent::effort::EffortMode;
    use mixdog_agent::effort::EffortRoute;
    use mixdog_agent::effort::EffortSnapshot;
    use mixdog_agent::effort::EffortWiring;
    for (provider, mode, carried) in
        [("anthropic-oauth", EffortMode::Anthropic, true), ("anthropic", EffortMode::Anthropic, true), ("openai", EffortMode::Responses, false)]
    {
        let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let adapter = Arc::new(RecordingEffort { provider: h.provider.clone(), seen: Mutex::new(Vec::new()) });
        let snap = |effort: &str| EffortSnapshot {
            provider: provider.into(),
            model: "claude-opus-5-5".into(),
            mode,
            initial_effort: "low".into(),
            effort: effort.into(),
            judged: false,
        };
        let mut first = AgentMessage::user("earlier");
        first.effort = Some(snap("low"));
        let mut second = AgentMessage::user("go");
        second.effort = Some(snap("high"));
        let mut cfg = config();
        // The turn runs at the effort judged for it; the conversation began at another.
        cfg.options.effort = Some("high".into());
        cfg.effort = Some(EffortWiring {
            route: EffortRoute {
                provider: provider.into(),
                model: "claude-opus-5.5".into(),
                mode: Some(mode),
                allowed: ["low", "medium", "high"].map(String::from).to_vec(),
                seed: Some(snap("high")),
                wire: Arc::new(|e| Some(e.to_owned())),
            },
            adapter: adapter.clone(),
        });
        finish(h.run(cfg, vec![Echo::tool()], vec![first, AgentMessage::assistant("a", Vec::new()), second])).await;
        let expected = mixdog_core_api::domain::provider::EffortProjection { initial_effort: "low".into(), updates: [(2, "high".to_owned())].into() };
        let requests = h.provider.requests();
        assert_eq!(requests.len(), 2, "{provider}");
        for request in &requests {
            assert_eq!(request.options.effort_projection, carried.then(|| expected.clone()), "{provider}");
        }
        assert_eq!(adapter.seen.lock().unwrap().len(), 2, "the adapter is handed the projection on either wire");
    }
}

/// Two turns of one session on an Anthropic route, the second judged at another effort, each run through the loop and
/// its request encoded by the Messages codec: the later body keeps every byte of the earlier one, up to its end, and the
/// change rides as a control message before the turn's user message.
#[tokio::test]
async fn an_effort_change_between_two_turns_keeps_every_byte_the_earlier_request_sent() {
    use mixdog_agent::effort::EffortMode;
    use mixdog_agent::effort::EffortRoute;
    use mixdog_agent::effort::EffortSnapshot;
    use mixdog_agent::effort::EffortWiring;
    use mixdog_ai::providers::anthropic::AnthropicCodec;
    use mixdog_ai::providers::anthropic::AnthropicConfig;
    use mixdog_ai::providers::anthropic::Flavor;
    use mixdog_ai::providers::anthropic::ModelCaps;
    const MODEL: &str = "claude-opus-5-5";
    fn snap(provider: &str, effort: &str) -> EffortSnapshot {
        EffortSnapshot {
            provider: provider.into(),
            model: MODEL.into(),
            mode: EffortMode::Anthropic,
            initial_effort: "low".into(),
            effort: effort.into(),
            judged: false,
        }
    }
    fn stamped(provider: &str, text: &str, effort: &str) -> AgentMessage {
        let mut message = AgentMessage::user(text);
        message.effort = Some(snap(provider, effort));
        message
    }
    /// One turn of the session at `effort`, over `messages`: the request the loop sent.
    async fn sent(provider: &str, effort: &str, messages: Vec<AgentMessage>) -> ModelRequest {
        let h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        let adapter = Arc::new(RecordingEffort { provider: h.provider.clone(), seen: Mutex::new(Vec::new()) });
        let mut cfg = config();
        cfg.options.effort = Some(effort.into());
        cfg.effort = Some(EffortWiring {
            route: EffortRoute {
                provider: provider.into(),
                model: MODEL.into(),
                mode: Some(EffortMode::Anthropic),
                allowed: ["low", "medium", "high"].map(String::from).to_vec(),
                seed: Some(snap(provider, effort)),
                wire: Arc::new(|e| Some(e.to_owned())),
            },
            adapter,
        });
        finish(h.run(cfg, Vec::new(), messages)).await;
        let mut request = (*h.provider.requests().pop().expect("the turn's request")).clone();
        request.model = MODEL.into();
        request
    }
    for (provider, flavor) in [("anthropic", Flavor::ApiKey), ("anthropic-oauth", Flavor::OAuth)] {
        let first = sent(provider, "low", vec![stamped(provider, "q1", "low")]).await;
        let history = vec![stamped(provider, "q1", "low"), AgentMessage::assistant("ok", Vec::new()), stamped(provider, "q2", "high")];
        let second = sent(provider, "high", history).await;
        let caps = ModelCaps {
            adaptive_thinking: true,
            effort_levels: ["low", "medium", "high"].map(String::from).to_vec(),
            max_output_tokens: Some(16384),
            ..ModelCaps::default()
        };
        let codec = AnthropicCodec::new(flavor, AnthropicConfig::new(Arc::new(move |_: &str| Some(caps.clone()))));
        let body = |request: &ModelRequest| -> serde_json::Value {
            let mut body: serde_json::Value = serde_json::from_slice(&codec.encode(request).expect("encodes").body).expect("a JSON body");
            // The cache reads the bytes without their breakpoints.
            for block in body["messages"].as_array_mut().expect("messages").iter_mut().filter_map(|m| m["content"].as_array_mut()).flatten() {
                block.as_object_mut().expect("a block").shift_remove("cache_control");
            }
            body
        };
        let (earlier, later) = (body(&first), body(&second));
        let frame = |body: &serde_json::Value| {
            let mut frame = body.clone();
            frame.as_object_mut().expect("a body").shift_remove("messages");
            frame
        };
        assert_eq!(frame(&earlier), frame(&later), "{provider}: nothing ahead of the messages moves with the effort");
        assert_eq!(later["output_config"]["effort"], "low", "{provider}: the conversation's first effort stays at the top");
        let (was, now) = (earlier["messages"].to_string(), later["messages"].to_string());
        assert!(now.starts_with(was.strip_suffix(']').expect("an array")), "{provider}: {was} is not a prefix of {now}");
        let messages = later["messages"].as_array().expect("messages");
        let roles: Vec<&str> = messages.iter().map(|m| m["role"].as_str().expect("a role")).collect();
        assert_eq!(roles, ["user", "assistant", "system", "user"], "{provider}");
        assert_eq!(messages[2], json!({ "role": "system", "content": [], "output_config": { "effort": "high" } }), "{provider}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_next_request_waits_for_the_step_judgment_and_carries_it() {
    use mixdog_agent::effort::EffortMode;
    use mixdog_agent::effort::EffortRoute;
    use mixdog_agent::effort::EffortSnapshot;
    use mixdog_agent::effort::EffortWiring;
    let mut h =
        Harness::new(vec![turn(vec![call("c1", "echo", json!({"i": 1})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let timer = Arc::new(HeldTimer::default());
    h.waiter = Arc::new(RecordedWait(Mutex::default(), Some(timer.clone())));
    let adapter = Arc::new(RecordingEffort { provider: h.provider.clone(), seen: Mutex::new(Vec::new()) });
    let seed = EffortSnapshot {
        provider: "openai".into(),
        model: "gpt-6-1".into(),
        mode: EffortMode::Responses,
        initial_effort: "low".into(),
        effort: "low".into(),
        judged: false,
    };
    let mut cfg = config();
    cfg.effort = Some(EffortWiring {
        route: EffortRoute {
            provider: "openai".into(),
            model: "gpt-6.1".into(),
            mode: Some(EffortMode::Responses),
            allowed: ["low", "high"].map(String::from).to_vec(),
            seed: Some(seed),
            wire: Arc::new(|e| Some(e.to_owned())),
        },
        adapter: adapter.clone(),
    });
    cfg.step_auto_effort = Some(mixdog_agent::step_effort::StepAutoEffort { request: "do it".into(), base: "low".into() });
    let judge = Arc::new(GatedJudge { entered: Default::default(), gate: tokio::sync::Notify::new() });
    let mut run = h.run(cfg, vec![Echo::tool()], vec![AgentMessage::user("do it")]);
    run.set_step_judge(judge.clone());
    let task = tokio::spawn(run.run());
    mixdog_rt::time::timeout(Duration::from_secs(30), timer.waiting.notified()).await.expect("the next request waits out the step grace");
    // The judge is held and the grace has not passed: the second request must not have been sent.
    assert_eq!(h.provider.requests().len(), 1);
    // The judgment resolves inside the grace, whose time never passes.
    judge.gate.notify_one();
    let output = mixdog_rt::time::timeout(Duration::from_secs(30), task).await.expect("the run ends once judged").unwrap().expect("run");
    assert_eq!(h.provider.requests().len(), 2);
    let seen = adapter.seen.lock().unwrap().clone();
    assert!(seen[0].as_ref().is_some_and(|p| p.updates.is_empty()), "the first request has nothing to update");
    let second = seen[1].as_ref().expect("the judged effort is on the very next request");
    assert_eq!(second.updates.iter().collect::<Vec<_>>(), [(&2, &"high".to_owned())]);
    assert_eq!(output.transcript[2].effort.as_ref().map(|s| s.effort.as_str()), Some("high"));
}

#[tokio::test]
async fn a_step_judge_that_never_answers_holds_the_next_request_for_the_grace_only() {
    use mixdog_agent::effort::EffortMode;
    use mixdog_agent::effort::EffortRoute;
    use mixdog_agent::effort::EffortSnapshot;
    use mixdog_agent::effort::EffortWiring;
    let mut h =
        Harness::new(vec![turn(vec![call("c1", "echo", json!({"i": 1})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let timer = Arc::new(HeldTimer::default());
    h.waiter = Arc::new(RecordedWait(Mutex::default(), Some(timer.clone())));
    let adapter = Arc::new(RecordingEffort { provider: h.provider.clone(), seen: Mutex::new(Vec::new()) });
    let seed = EffortSnapshot {
        provider: "openai".into(),
        model: "gpt-6-1".into(),
        mode: EffortMode::Responses,
        initial_effort: "low".into(),
        effort: "low".into(),
        judged: false,
    };
    let mut cfg = config();
    cfg.effort = Some(EffortWiring {
        route: EffortRoute {
            provider: "openai".into(),
            model: "gpt-6.1".into(),
            mode: Some(EffortMode::Responses),
            allowed: ["low", "high"].map(String::from).to_vec(),
            seed: Some(seed),
            wire: Arc::new(|e| Some(e.to_owned())),
        },
        adapter: adapter.clone(),
    });
    cfg.step_auto_effort = Some(mixdog_agent::step_effort::StepAutoEffort { request: "do it".into(), base: "low".into() });
    let mut run = h.run(cfg, vec![Echo::tool()], vec![AgentMessage::user("do it")]);
    run.set_step_judge(Arc::new(SilentJudge));
    let task = tokio::spawn(run.run());
    mixdog_rt::time::timeout(Duration::from_secs(30), timer.waiting.notified()).await.expect("the next request waits out the step grace");
    assert_eq!(*h.waiter.0.lock().unwrap(), [mixdog_agent::step_effort::STEP_EFFORT_GRACE]);
    assert_eq!(h.provider.requests().len(), 1, "held while the grace has not passed");
    // The grace passes; the judge still has not answered.
    timer.elapse.notify_one();
    let output = mixdog_rt::time::timeout(Duration::from_secs(30), task).await.expect("the request goes out once the grace has passed").unwrap().expect("run");
    assert_eq!(h.provider.requests().len(), 2);
    assert!(output.transcript[2].effort.is_none(), "an unanswered step stays at the effort in force");
}

#[tokio::test]
async fn each_send_is_captured_with_its_request_and_settled_with_its_reply() {
    let log = Arc::new(SideLog::default());
    let mut h = Harness::new(vec![turn(vec![text("first"), done(StopReason::EndTurn)]), turn(vec![text("second"), done(StopReason::EndTurn)])]);
    h.side = Some(Arc::new(SideTap(log.clone())));
    h.steer.push(DrainStage::Terminal, "one more thing");
    finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(*log.0.lock().unwrap(), ["begin:1", "settle:first", "begin:3", "settle:second"]);
}

/// `adoptDynamicToolChanges`: the second request keeps the eager `echo` it started with and adopts the changed
/// definition of the MCP tool.
#[tokio::test]
async fn a_changed_mcp_definition_reaches_the_next_request_and_an_eager_one_does_not() {
    let echo = Echo::tool();
    let described = |name: &str, description: &str| -> Arc<dyn Tool> {
        Arc::new(Echo(ToolSpec { name: name.into(), description: description.into(), ..echo.spec().clone() }))
    };
    let set = |echo_text: &str, ping_text: &str| mixdog_agent::tools::ToolSet::new(vec![described("echo", echo_text), described("mcp__srv__ping", ping_text)]);
    let mut h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("done"), done(StopReason::EndTurn)])]);
    h.mcp = Some(Arc::new(SwapMcp(std::sync::Mutex::new([set("echo", "ping v1"), set("echo changed", "ping v2")].into()))));
    finish(h.run(config(), vec![echo.clone(), described("mcp__srv__ping", "ping v1")], vec![AgentMessage::user("go")])).await;
    let sent: Vec<Vec<(String, String)>> =
        h.provider.requests().iter().map(|r| r.tools.iter().map(|t| (t.name.clone(), t.description.clone())).collect()).collect();
    let pair = |name: &str, text: &str| (name.to_owned(), text.to_owned());
    assert_eq!(sent[0], [pair("echo", "echo"), pair("mcp__srv__ping", "ping v1")]);
    assert_eq!(sent[1], [pair("echo", "echo"), pair("mcp__srv__ping", "ping v2")]);
}

/// `snapshotProviderRequestTools` runs at the request boundary: what it adds to the candidate list is sent marked
/// `defer_loading`, after the eager tools.
#[tokio::test]
async fn the_request_carries_the_deferred_snapshot() {
    let mut h = Harness::new(vec![turn(vec![text("done"), done(StopReason::EndTurn)])]);
    h.mcp = Some(Arc::new(SnapshotMcp));
    finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    let sent: Vec<(String, bool)> = h.provider.requests()[0].tools.iter().map(|t| (t.name.clone(), t.defer_loading)).collect();
    assert_eq!(sent, [("echo".to_owned(), false), ("office".to_owned(), true)]);
}

#[tokio::test]
async fn a_failed_tool_snapshot_fails_the_request() {
    let mut h = Harness::new(vec![turn(vec![text("done"), done(StopReason::EndTurn)])]);
    h.mcp = Some(Arc::new(FailingMcp));
    let failure = h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")]).run().await.expect_err("the snapshot threw");
    assert!(
        matches!(&failure.error, AgentError::RequestTools(text) if text == "provider tool snapshot: selected tool identity mismatch"),
        "{:?}",
        failure.error
    );
    assert!(h.provider.requests().is_empty(), "nothing was sent");
}
