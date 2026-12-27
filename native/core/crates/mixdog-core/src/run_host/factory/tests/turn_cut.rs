use mixdog_ai::providers::anthropic::{AnthropicCodec, AnthropicConfig, Flavor, ModelCaps};
use mixdog_core_api::domain::provider::{Exposure, ProviderReplay, TransportFault};

use super::*;

/// A response whose stream ends in a connection cut after its events, with the exposure the transport saw; a held one waits
/// before its last event until the test lets it.
struct Cut(VecDeque<StreamEvent>, Option<ProviderError>, Option<Arc<tokio::sync::Notify>>);

#[async_trait]
impl ModelStream for Cut {
    async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
        if self.0.len() == 1
            && let Some(release) = self.2.take()
        {
            release.notified().await;
        }
        match self.0.pop_front() {
            Some(event) => Some(Ok(event)),
            None => self.1.take().map(Err),
        }
    }
    fn delivery(&self) -> DeliveryState {
        DeliveryState::Accepted
    }
    fn on_wire_left(&mut self, _left: std::sync::Arc<dyn Fn() + Send + Sync>) {}
}

struct CutFault {
    tool_input_cut: bool,
    signed_thinking: bool,
}

impl CutFault {
    fn tool_input() -> Self {
        Self { tool_input_cut: true, signed_thinking: false }
    }

    fn tool_input_with_thinking() -> Self {
        Self { tool_input_cut: true, signed_thinking: true }
    }

    fn stream_with_thinking() -> Self {
        Self { tool_input_cut: false, signed_thinking: true }
    }
}

struct CutScripted {
    id: ProviderId,
    codec: AnthropicCodec,
    policy: RetryPolicy,
    keepalive: KeepaliveSchedule,
    script: Mutex<VecDeque<(Vec<StreamEvent>, Option<CutFault>)>>,
    requests: Mutex<Vec<Arc<ModelRequest>>>,
    /// The attempts (by number, from 0) whose stream holds its last event until the test lets it.
    holds: Vec<(usize, Arc<tokio::sync::Notify>)>,
}

#[async_trait]
impl ProviderAdapter for CutScripted {
    fn release_send(&self, _group: &str) {}
    fn id(&self) -> &ProviderId {
        &self.id
    }
    fn codec(&self) -> &dyn WireCodec {
        &self.codec
    }
    fn retry_policy(&self) -> &RetryPolicy {
        &self.policy
    }
    fn keepalive(&self) -> &KeepaliveSchedule {
        &self.keepalive
    }
    async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        let number = {
            let mut requests = lock(&self.requests);
            requests.push(request);
            requests.len() - 1
        };
        let held = self.holds.iter().find(|(held, _)| *held == number).map(|(_, release)| release.clone());
        let (events, cut) = lock(&self.script).pop_front().expect("provider script exhausted");
        let error = cut.map(|fault| {
            let mut error = ProviderError::transport(TransportFault::H2GoAway { code: 0 }, DeliveryState::Accepted);
            error.exposure = Exposure { text_emitted: true, tool_input_cut: fault.tool_input_cut, ..Exposure::default() };
            if fault.signed_thinking {
                let thinking = json!({ "type": "thinking", "thinking": "weighing options", "signature": "sig-1" });
                error.partial_thinking_blocks = vec![thinking.clone()];
                error.partial_replay = Some(Box::new(ProviderReplay { owner: ProviderId::from("anthropic"), items: Value::Array(vec![thinking]) }));
            }
            error
        });
        Ok(Box::new(Cut(events.into(), error, held)))
    }
}

fn done() -> StreamEvent {
    StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }
}

fn anthropic_codec() -> AnthropicCodec {
    AnthropicCodec::new(Flavor::OAuth, AnthropicConfig::new(Arc::new(|_: &str| None)))
}

fn encode_messages(codec: &AnthropicCodec, request: &ModelRequest) -> Vec<Value> {
    let wire = codec.encode(request).expect("anthropic encode");
    let body: Value = serde_json::from_slice(&wire.body).expect("json body");
    body["messages"].as_array().expect("messages array").clone()
}

fn assert_no_thinking_only_assistant_turn(codec: &AnthropicCodec, request: &ModelRequest) {
    for message in encode_messages(codec, request) {
        if message["role"] != "assistant" {
            continue;
        }
        match &message["content"] {
            Value::Array(blocks) => {
                assert!(
                    blocks.iter().any(|block| !matches!(block.get("type").and_then(Value::as_str), Some("thinking" | "redacted_thinking"))),
                    "replay assistant turn must not be thinking-only: {blocks:?}"
                );
            }
            Value::String(text) => assert!(!text.trim().is_empty(), "replay assistant turn must not be blank"),
            other => panic!("unexpected assistant content shape: {other:?}"),
        }
    }
}

struct CutOutcome {
    rows: Vec<String>,
    handoff: Value,
    requests: Vec<Arc<ModelRequest>>,
    codec: AnthropicCodec,
}

/// A turn started over `script` through the run host's own observer and sink, not waited for yet.
struct CutTurn {
    rig: Rig,
    directory: Arc<SessionDirectory>,
    id: ThreadId,
    handle: Arc<mixdog_core_session::session::SessionHandle>,
    provider: Arc<CutScripted>,
    _workspace: tempfile::TempDir,
}

/// Starts one turn over `script`; each attempt `holds` names holds its last event until its notice is given.
async fn start_cut_turn(script: Vec<(Vec<StreamEvent>, Option<CutFault>)>, holds: Vec<(usize, Arc<tokio::sync::Notify>)>) -> CutTurn {
    let mut policy = RetryPolicy::codex_default();
    let mixdog_core_api::domain::retry::Backoff::Ladder(steps) = &mut policy.transport.schedule.backoff else {
        panic!("codex_default transport row uses a ladder");
    };
    steps.fill(std::time::Duration::ZERO);
    start_cut_turn_with_policy(script, holds, policy).await
}

/// A process over the store of `rig` whose runs ask `provider`.
fn cut_deps(rig: &Rig, provider: &Arc<CutScripted>, workspace: &std::path::Path) -> mixdog_core_session::session::SessionDeps {
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(mixdog_core_session::session::testing::RecordTranscript::new());
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(Parts { provider: provider.clone(), workspace: workspace.to_path_buf(), more: Vec::new(), settle: None, effort: None }),
    ));
    deps
}

async fn start_cut_turn_with_policy(
    script: Vec<(Vec<StreamEvent>, Option<CutFault>)>,
    holds: Vec<(usize, Arc<tokio::sync::Notify>)>,
    policy: RetryPolicy,
) -> CutTurn {
    let provider = Arc::new(CutScripted {
        id: ProviderId::from("anthropic"),
        codec: anthropic_codec(),
        policy,
        keepalive: KeepaliveSchedule::SPEC,
        script: Mutex::new(script.into()),
        requests: Mutex::new(Vec::new()),
        holds,
    });
    let workspace = tempfile::tempdir().unwrap();
    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(Arc::new(cut_deps(&rig, &provider, workspace.path()))));
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
    CutTurn { rig, directory, id, handle, provider, _workspace: workspace }
}

/// Runs one turn over `script` through the run host's own observer and sink, returning the thread's
/// agent-message rows, reasoning items, `lastHandoff`, and sent provider requests once the turn ends.
async fn run_cut_turn(script: Vec<(Vec<StreamEvent>, Option<CutFault>)>) -> CutOutcome {
    settle_cut_turn(start_cut_turn(script, Vec::new()).await).await
}

/// Waits for the turn's end.
async fn until_settled(handle: &mixdog_core_session::session::SessionHandle) {
    eventually_on_awaiting(|| "the turn's result on the record".to_owned(), &[handle.stepped()], || handle.header_snapshot().get("lastHandoff").cloned()).await;
    eventually_on_awaiting(|| "the turn settled".to_owned(), &[handle.stepped()], || (!handle.turn_busy()).then_some(())).await;
}

/// The reply rows, cards and thinking rows among `items`, in order.
fn shown_rows(items: &[Arc<ThreadItem>]) -> Vec<String> {
    items
        .iter()
        .filter_map(|item| match item.as_ref() {
            ThreadItem::AgentMessage { text: MaybeBlob::Inline(text), .. } => Some(text.clone()),
            ThreadItem::ToolCall { run, .. } => Some(format!("card {}", run.call_id.as_deref().unwrap_or_default())),
            ThreadItem::Reasoning { content, .. } => Some(format!("thinking {content:?}")),
            _ => None,
        })
        .collect()
}

/// The rows of `turn`'s thread as a process that opens it anew shows them.
async fn reopened_rows(turn: CutTurn) -> Vec<String> {
    let CutTurn { rig, directory, id, .. } = turn;
    directory.shutdown().await;
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(mixdog_core_session::session::testing::RecordTranscript::new());
    let reopened = SessionDirectory::new(Arc::new(deps));
    let handle = reopened.open_handle(&id, &CallContext::internal("test")).await.expect("reopen");
    eventually_on_awaiting(|| "the reopen".to_owned(), &[handle.stepped()], || handle.recovered().then_some(())).await;
    let rows = shown_rows(&handle.view_items());
    reopened.shutdown().await;
    rows
}

/// Waits for the turn's end and reads what it left.
async fn settle_cut_turn(turn: CutTurn) -> CutOutcome {
    let CutTurn { directory, handle, provider, .. } = turn;
    let codec = anthropic_codec();
    until_settled(&handle).await;
    let handoff = handle.header_snapshot()["lastHandoff"].clone();
    let items = handle.view_items();
    let rows = items
        .iter()
        .filter_map(|item| match item.as_ref() {
            ThreadItem::AgentMessage { text: MaybeBlob::Inline(text), .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    let requests = lock(&provider.requests).clone();
    directory.shutdown().await;
    CutOutcome { rows, handoff, requests, codec }
}

/// The frames of the content block `index`.
fn block_frames(index: u64, block: &Value, deltas: &[Value]) -> Vec<Value> {
    let mut frames = vec![json!({ "type": "content_block_start", "index": index, "content_block": block })];
    frames.extend(deltas.iter().map(|delta| json!({ "type": "content_block_delta", "index": index, "delta": delta })));
    frames.push(json!({ "type": "content_block_stop", "index": index }));
    frames
}

fn thinking_frames(index: u64, text: &str, signature: &str) -> Vec<Value> {
    block_frames(
        index,
        &json!({ "type": "thinking", "thinking": "", "signature": "" }),
        &[json!({ "type": "thinking_delta", "thinking": text }), json!({ "type": "signature_delta", "signature": signature })],
    )
}

fn echo_frames(index: u64, id: &str) -> Vec<Value> {
    let input = json!({ "type": "input_json_delta", "partial_json": format!("{{\"a\":\"{id}\"}}") });
    block_frames(index, &json!({ "type": "tool_use", "id": id, "name": "echo", "input": {} }), &[input])
}

/// The events of a response of `blocks` that ends in its calls, decoded as the codec decodes the answer to its own request;
/// `progress_notes`: the user chose the notes over the reasoning's summary.
fn decoded(progress_notes: bool, blocks: &[Vec<Value>]) -> Vec<StreamEvent> {
    let caps = ModelCaps { adaptive_thinking: true, effort_levels: vec!["high".into()], thinking_display_updates: true, ..ModelCaps::default() };
    let config = AnthropicConfig { progress_notes: Arc::new(move || progress_notes), ..AnthropicConfig::new(Arc::new(move |_: &str| Some(caps.clone()))) };
    let codec = AnthropicCodec::new(Flavor::OAuth, config);
    let asked = ModelRequest { model: "claude-opus-5-6".into(), messages: Vec::new(), tools: Vec::new(), options: Default::default() };
    let mut decoder = codec.decoder(&asked);
    let mut frames = vec![json!({ "type": "message_start", "message": { "model": "claude-opus-5-6", "usage": { "input_tokens": 1 } } })];
    frames.extend(blocks.concat());
    frames.push(json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 1 } }));
    frames.push(json!({ "type": "message_stop" }));
    let mut events: Vec<StreamEvent> =
        frames.iter().flat_map(|frame| decoder.feed(format!("data: {frame}\n\n").as_bytes()).expect("a decodable frame")).collect();
    events.extend(decoder.finish().expect("a whole response"));
    events
}

/// The notes Claude writes among its summarized reasoning are rows of the reply where they stood, each thought without their
/// words and the text before or after them a row of its own, the one named the answer, live and on reload; no item shows for the
/// break between two of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notes_among_summarized_reasoning_are_rows_where_they_stood_live_and_on_reload() {
    // The header alone: `{2: {1: {8: kind}}}`.
    let (note, reasoning) = ("Eg0KC0IJbmFycmF0aW9u", "EgwKCkIIdGhpbmtpbmc=");
    let first = decoded(
        false,
        &[
            thinking_frames(0, "weighing", reasoning),
            thinking_frames(1, "Reading a.", note),
            thinking_frames(2, "hm", reasoning),
            thinking_frames(3, "Reading b.\n\n", note),
            echo_frames(4, "c1"),
            thinking_frames(5, "so", reasoning),
            block_frames(6, &json!({ "type": "text", "text": "" }), &[json!({ "type": "text_delta", "text": "Both look fine." })]),
            thinking_frames(7, "Reading c.", note),
            echo_frames(8, "c2"),
        ],
    );
    let turn = start_cut_turn(vec![(first, None), (vec![StreamEvent::TextDelta("all done".into()), done()], None)], Vec::new()).await;
    until_settled(&turn.handle).await;
    let frames = turn.rig.feeds.frames(turn.id.as_str());
    let started: Vec<&str> = frames
        .iter()
        .filter(|(_, method, _)| method == "item/started")
        .filter_map(|(_, _, params)| params["item"]["type"].as_str())
        .filter(|kind| matches!(*kind, "agentMessage" | "reasoning"))
        .collect();
    assert_eq!(started, ["reasoning", "agentMessage", "reasoning", "agentMessage", "reasoning", "agentMessage", "agentMessage", "agentMessage"]);
    let expected = [
        "thinking [\"weighing\"]",
        "Reading a.",
        "thinking [\"hm\"]",
        "Reading b.",
        "card c1",
        "thinking [\"so\"]",
        "Both look fine.",
        "Reading c.",
        "card c2",
        "all done",
    ];
    let items = turn.handle.view_items();
    assert_eq!(shown_rows(&items), expected);
    let answer = turn.rig.store.records(&turn.id).into_iter().find_map(|(_, record)| match record {
        Record::Item(item) => match &item.body {
            Slot::Inline(body) => body.pointer("/meta/answerId").and_then(Value::as_str).map(str::to_owned),
            _ => None,
        },
        _ => None,
    });
    let answered = items.iter().find(|item| Some(item.id().as_str()) == answer.as_deref()).expect("the answer's row");
    assert_eq!(shown_rows(std::slice::from_ref(answered)), ["Both look fine."]);
    assert_eq!(reopened_rows(turn).await, expected, "the reopened rows are the rows shown");
}

/// A response whose first thinking block is reasoning (no text) and whose second is the note Claude wrote for the user before
/// two calls, decoded as the codec decodes the answer to its own request: the note is the reply's row ahead of the cards,
/// live and on reload, no thinking row shows, and the next request carries both blocks back as they came.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_note_written_before_parallel_calls_is_shown_live_and_on_reload_and_goes_back_as_it_came() {
    let note = "Reading both files.\n\n";
    let first = decoded(true, &[thinking_frames(0, "", "sig-reasoning"), thinking_frames(1, note, "sig-note"), echo_frames(2, "c1"), echo_frames(3, "c2")]);

    let turn = start_cut_turn(vec![(first, None), (vec![StreamEvent::TextDelta("all done".into()), done()], None)], Vec::new()).await;
    until_settled(&turn.handle).await;
    let streamed = turn.rig.feeds.frames(turn.id.as_str()).iter().any(|(_, method, params)| method == "item/agentMessage/delta" && params["delta"] == note);
    assert!(streamed, "the note streams to the clients as the reply's text does");
    let expected = ["Reading both files.", "card c1", "card c2", "all done"];
    assert_eq!(shown_rows(&turn.handle.view_items()), expected);
    let requests = lock(&turn.provider.requests).clone();
    let sent = encode_messages(&anthropic_codec(), &requests[1]);
    let reply = sent.iter().find(|message| message["role"] == "assistant").expect("the reply goes back");
    assert_eq!(
        reply["content"].as_array().expect("blocks")[..2],
        [json!({ "type": "thinking", "thinking": "", "signature": "sig-reasoning" }), json!({ "type": "thinking", "thinking": note, "signature": "sig-note" })]
    );
    assert_eq!(reopened_rows(turn).await, expected, "the reopened rows are the rows shown");
}

/// Shown text with a signed thinking block in `partial_replay` before a cut tool input: the replay assistant turn
/// carries the kept text and is never lowered as thinking-only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shown_text_with_signed_thinking_replay_never_sends_thinking_only_turn() {
    let outcome = run_cut_turn(vec![
        (vec![StreamEvent::TextDelta("part".into())], Some(CutFault::tool_input_with_thinking())),
        (vec![StreamEvent::TextDelta("split".into()), done()], None),
    ])
    .await;
    assert_eq!(outcome.requests.len(), 2);
    assert_no_thinking_only_assistant_turn(&outcome.codec, &outcome.requests[1]);
    let replay_messages = encode_messages(&outcome.codec, &outcome.requests[1]);
    assert!(
        replay_messages.iter().any(|message| {
            message["role"] == "assistant"
                && match &message["content"] {
                    Value::Array(blocks) => blocks.iter().any(|block| block["type"] == "text" && block["text"] == "part"),
                    Value::String(text) => text == "part",
                    _ => false,
                }
        }),
        "kept text must appear in the replay assistant turn: {replay_messages:?}"
    );
    assert_eq!(outcome.handoff, json!("part\n\nsplit"));
}

/// Text shown before each of two cuts in one ladder: both are kept, in order, and the replay repeats neither.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_cuts_each_after_shown_text_keep_both_and_repeat_neither() {
    let outcome = run_cut_turn(vec![
        (vec![StreamEvent::TextDelta("one".into())], Some(CutFault::tool_input())),
        (vec![StreamEvent::TextDelta("two".into())], Some(CutFault::tool_input())),
        (vec![StreamEvent::TextDelta("three".into()), done()], None),
    ])
    .await;
    assert_eq!(outcome.requests.len(), 3);
    assert_no_thinking_only_assistant_turn(&outcome.codec, &outcome.requests[1]);
    assert_no_thinking_only_assistant_turn(&outcome.codec, &outcome.requests[2]);
    for text in ["one", "two", "three"] {
        assert_eq!(outcome.rows.iter().filter(|row| row.as_str() == text).count(), 1, "{text} is one row of its own: {:?}", outcome.rows);
    }
    assert_eq!(outcome.handoff, json!("one\n\ntwo\n\nthree"));
}

/// Progress, then the blank text a model streams between its thinking and its next block, then a cut mid-stream: blank
/// text is no kept text. The progress settles for display only, the signed thinking goes with the attempt, and the
/// replay carries neither an assistant turn nor an empty-turn nudge.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn progress_then_blank_text_then_a_cut_settles_for_display_and_replays() {
    let outcome = run_cut_turn(vec![
        (vec![StreamEvent::ProgressDelta("thinking it over".into()), StreamEvent::TextDelta("\n".into())], Some(CutFault::stream_with_thinking())),
        (vec![StreamEvent::TextDelta("the answer".into()), done()], None),
    ])
    .await;
    assert_eq!(outcome.requests.len(), 2);
    let replay_messages = encode_messages(&outcome.codec, &outcome.requests[1]);
    assert!(replay_messages.iter().all(|message| message["role"] != "assistant"), "the dead attempt is no history: {replay_messages:?}");
    assert!(!Value::Array(replay_messages.clone()).to_string().contains("Empty response"), "no empty-turn nudge: {replay_messages:?}");
    assert_eq!(outcome.rows.iter().filter(|text| text.trim() == "thinking it over").count(), 1, "the progress shows once: {:?}", outcome.rows);
    assert!(outcome.rows.iter().any(|text| text == "the answer"), "the answer is a row of its own: {:?}", outcome.rows);
    assert!(outcome.rows.iter().all(|text| !text.trim().is_empty()), "no blank row: {:?}", outcome.rows);
    assert_eq!(outcome.handoff, json!("the answer"));
}

/// The process dies in the middle of a thought: the next one shows it where it stood, once and with its times, beside a thought
/// that had its row by then, and the model is sent none of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thought_a_crash_cut_is_kept_and_never_sent() {
    let thinks = |text: &str| StreamEvent::ReasoningDelta(text.into());
    let says = |text: &str| StreamEvent::TextDelta(text.into());
    for (streamed, drafted, expected) in [
        (vec![thinks("weighing")], "weighing", vec!["thinking [\"weighing\"]"]),
        (vec![says("Half."), thinks("weighing")], "weighing", vec!["Half.", "thinking [\"weighing\"]"]),
        (vec![thinks("one"), says("Half."), thinks("weighing")], "weighing", vec!["thinking [\"one\"]", "Half.", "thinking [\"weighing\"]"]),
        (vec![StreamEvent::ReasoningRedacted], "\"redacted\":true", vec!["thinking []"]),
    ] {
        let script = vec![([streamed, vec![StreamEvent::ProviderKeepalive]].concat(), None), (vec![says("Going on."), done()], None)];
        let turn = start_cut_turn(script, vec![(0, Arc::new(tokio::sync::Notify::new()))]).await;
        until_drafted(&turn, drafted).await;
        // The process ends here: what the next one finds is the log and the draft file.
        let next = Rig::new();
        for (_, record) in turn.rig.store.records(&turn.id) {
            next.store.append_record(&turn.id, record);
        }
        for (rid, bodies) in turn.rig.store.draft_files(&turn.id) {
            lock(&next.store.drafts).insert((turn.id.as_str().to_owned(), rid), bodies);
        }
        let reopened = Arc::new(SessionDirectory::new(Arc::new(cut_deps(&next, &turn.provider, turn._workspace.path()))));
        let handle = reopened.open_handle(&turn.id, &CallContext::internal("test")).await.expect("reopen");
        eventually_on_awaiting(|| "the recovery".to_owned(), &[handle.stepped()], || handle.recovered().then_some(())).await;
        let items = handle.view_items();
        assert_eq!(shown_rows(&items), expected);
        for item in items.iter() {
            if let ThreadItem::Reasoning { meta, .. } = item.as_ref() {
                assert!(meta.ext["startedAt"].as_i64().zip(meta.at).is_some_and(|(from, to)| from <= to), "{meta:?}");
            }
        }
        handle
            .request(request("turn/start", json!({ "threadId": turn.id, "opId": "op-2", "input": { "prompt": "go on" } }), "op-2"))
            .await
            .expect("turn/start");
        until_settled(&handle).await;
        let requests = lock(&turn.provider.requests).clone();
        let sent = Value::Array(encode_messages(&anthropic_codec(), requests.last().expect("the next request"))).to_string();
        assert!(sent.contains("go on") && !sent.contains("weighing") && !sent.contains("\"thinking\""), "{sent}");
        reopened.shutdown().await;
        turn.directory.shutdown().await;
    }
}

/// A Stop in the middle of a thought, after the turn worked or said something: what the thought said by then stays behind it,
/// on the screen and when the thread is opened anew.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thought_a_stop_cut_after_earlier_work_is_kept() {
    for said in [None, Some("Half.")] {
        let mut cut: Vec<StreamEvent> = said.map(|text| StreamEvent::TextDelta(text.into())).into_iter().collect();
        cut.extend([StreamEvent::ReasoningDelta("weighing".into()), StreamEvent::ProviderKeepalive]);
        let script = vec![(vec![tool_call("c1", "echo"), tool_use()], None), (cut, None)];
        let turn = start_cut_turn(script, vec![(1, Arc::new(tokio::sync::Notify::new()))]).await;
        let mut expected = vec!["card c1"];
        expected.extend(said);
        expected.push("thinking [\"weighing\"]");
        let rows = || shown_rows(&turn.handle.view_items());
        eventually_on_awaiting(|| format!("the thought streaming: {:?}", rows()), &[turn.handle.stepped()], || (rows() == expected).then_some(())).await;
        let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
        turn.handle.stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: None, submission_id: None, ctx }).await.expect("stop");
        let ended = || {
            let records = turn.rig.store.records(&turn.id);
            records.iter().any(|(_, record)| matches!(record, Record::Run(run) if matches!(run.phase, mixdog_store::schema::record::RunPhase::Interrupted)))
        };
        eventually_on_awaiting(
            || "the stopped turn's end".to_owned(),
            &[&turn.rig.store.committed, turn.handle.stepped()],
            || (!turn.handle.turn_busy() && ended()).then_some(()),
        )
        .await;
        assert_eq!(rows(), expected, "{said:?}");
        assert_eq!(reopened_rows(turn).await, expected, "{said:?}: the reopened rows");
    }
}

/// The draft a recovery of the running turn would take: its file folded as the store folds it at open.
fn recovered_draft(rig: &Rig, id: &ThreadId) -> mixdog_core_session::session::turn_draft::RunDraft {
    let records = rig.store.records(id);
    let landed = |iid: &str| records.iter().any(|(_, record)| matches!(record, Record::Item(item) if item.iid.as_str() == iid));
    let mut draft = mixdog_core_session::session::turn_draft::RunDraft::default();
    for (_, bodies) in rig.store.draft_files(id) {
        draft.apply_file(&bodies, &landed, |_| false);
    }
    draft
}

/// Whether the run's draft file ever held `text`.
fn drafted(rig: &Rig, id: &ThreadId, text: &str) -> bool {
    rig.store.draft_files(id).iter().any(|(_, bodies)| bodies.iter().any(|body| body.to_string().contains(text)))
}

/// A display-only row (no model message) of `text`.
fn display_row(record: &Record, text: &str) -> bool {
    matches!(record, Record::Item(item) if !item.model && matches!(&item.body, Slot::Inline(body) if body["text"] == text))
}

/// The cut attempt's first script entry: progress, then a keepalive its stream holds until the test lets it, so the cut
/// comes once the progress is drafted. A cut right after the progress would come before its throttled draft is written,
/// and the settle at the cut leaves that write nothing to take.
fn drafted_progress_then_a_cut() -> (Vec<StreamEvent>, Option<CutFault>) {
    (vec![StreamEvent::ProgressDelta("thinking it over".into()), StreamEvent::ProviderKeepalive], Some(CutFault::stream_with_thinking()))
}

/// Waits until the run's draft file holds `text`.
async fn until_drafted(turn: &CutTurn, text: &str) {
    let (rig, id) = (&turn.rig, &turn.id);
    eventually_on_awaiting(
        || format!("{text:?} drafted: {:?}", rig.store.draft_files(id)),
        &[&rig.store.committed, turn.handle.stepped()],
        || drafted(rig, id, text).then_some(()),
    )
    .await;
}

/// The settle's display row is written only once the draft no longer holds the settled text: a process that dies with
/// the row's write under way recovers none of that text into the model's history.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_settle_clears_the_draft_before_its_display_row_is_written() {
    let cut = Arc::new(tokio::sync::Notify::new());
    let turn =
        start_cut_turn(vec![drafted_progress_then_a_cut(), (vec![StreamEvent::TextDelta("the answer".into()), done()], None)], vec![(0, cut.clone())]).await;
    until_drafted(&turn, "thinking it over").await;
    let (rig, id) = (&turn.rig, &turn.id);
    let (arrived, go) = rig.store.hold_record(|record| display_row(record, "thinking it over"));
    cut.notify_one();
    mixdog_core_session::session::testing::awaiting(|| "the display row's write".to_owned(), arrived.notified()).await;
    let draft = recovered_draft(rig, id);
    let written = rig.store.records(id).iter().any(|(_, record)| display_row(record, "thinking it over"));
    go.send(()).expect("the held write waits");
    assert!(!written, "the row's write is held");
    assert!(!draft.text.contains("thinking it over"), "the draft gave up the settled text before its row's write: {draft:?}");
    let outcome = settle_cut_turn(turn).await;
    assert_eq!(outcome.handoff, json!("the answer"));
    assert_eq!(outcome.rows.iter().filter(|text| text.as_str() == "thinking it over").count(), 1, "{:?}", outcome.rows);
}

/// An attempt that kept nothing settles as the loop decides so, before its backoff: in the wait its display row is stored, the
/// draft holds none of it, and the prompt its text committed is the user's again. A Stop then is that of a turn that answered
/// nothing: the question goes back to the composer, and no row of the turn is left as an answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_in_the_backoff_keeps_none_of_the_settled_attempt_as_an_answer() {
    let turn = start_cut_turn_with_policy(
        vec![
            (vec![StreamEvent::ProgressDelta("thinking it over".into())], Some(CutFault::stream_with_thinking())),
            (vec![StreamEvent::TextDelta("never".into()), done()], None),
        ],
        Vec::new(),
        RetryPolicy::codex_default(),
    )
    .await;
    let (rig, id) = (&turn.rig, &turn.id);
    let requests = || lock(&turn.provider.requests).len();
    eventually_on_awaiting(
        || format!("the settle in the backoff: {} requests, draft {:?}", requests(), recovered_draft(rig, id)),
        &[turn.handle.stepped()],
        || {
            let shown = rig.store.records(id).iter().any(|(_, record)| display_row(record, "thinking it over"));
            let drafted = recovered_draft(rig, id).text.contains("thinking it over");
            (shown && !drafted && requests() == 1).then_some(())
        },
    )
    .await;
    let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
    let stopped =
        turn.handle.stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: None, submission_id: None, ctx }).await.expect("stop in the backoff");
    assert_eq!(stopped["restoreText"], json!("go"), "the question goes back to the composer: {stopped}");
    let left = || {
        turn.handle
            .view_items()
            .iter()
            .filter(|item| matches!(item.as_ref(), ThreadItem::UserMessage { .. } | ThreadItem::AgentMessage { .. }))
            .cloned()
            .collect::<Vec<_>>()
    };
    let rewound = || rig.store.records(id).iter().any(|(_, record)| matches!(record, Record::Rewind(_)));
    eventually_on_awaiting(
        || format!("the stopped turn's end, its question handed back: rewound {}, left {:?}", rewound(), left()),
        &[&rig.store.committed, turn.handle.stepped()],
        || (!turn.handle.turn_busy() && rewound() && left().is_empty()).then_some(()),
    )
    .await;
    assert_eq!(requests(), 1, "no replay after the stop");
    let answered = rig
        .store
        .records(id)
        .into_iter()
        .any(|(_, record)| matches!(&record, Record::Item(item) if item.model && matches!(&item.body, Slot::Inline(body) if body["role"] == "assistant")));
    assert!(!answered, "no answer row: {:?}", rig.store.records(id));
    turn.directory.shutdown().await;
}

/// A Stop while the settle is on its way, after the run took the cut attempt's text and before the session settled it: the
/// Stop finds the prompt committed by that text and hands nothing back, and the turn's close, which finds none of the text,
/// keeps the question as the Stop decided. The reply and the transcript agree.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_while_the_settle_is_on_its_way_keeps_the_question_it_did_not_hand_back() {
    let (held, go) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
    SETTLE_HOLDS.lock().unwrap().push(("weighing the stop".to_owned(), held.clone(), go.clone()));
    let turn = start_cut_turn_with_policy(
        vec![
            (vec![StreamEvent::ProgressDelta("weighing the stop".into())], Some(CutFault::stream_with_thinking())),
            (vec![StreamEvent::TextDelta("never".into()), done()], None),
        ],
        Vec::new(),
        RetryPolicy::codex_default(),
    )
    .await;
    let (rig, id) = (&turn.rig, &turn.id);
    mixdog_core_session::session::testing::awaiting(|| "the settle held on its way".to_owned(), held.notified()).await;
    eventually_on_awaiting(
        || "the shown text in the session".to_owned(),
        &[turn.handle.stepped()],
        || {
            let shown = turn
                .handle
                .view_items()
                .iter()
                .any(|item| matches!(item.as_ref(), ThreadItem::AgentMessage { text: MaybeBlob::Inline(text), .. } if text == "weighing the stop"));
            shown.then_some(())
        },
    )
    .await;
    let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
    let stopped =
        turn.handle.stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: None, submission_id: None, ctx }).await.expect("stop in the window");
    go.notify_one();
    assert_eq!(stopped["restoreText"], json!(""), "the Stop found the prompt answered by the shown text: {stopped}");
    let ended = || {
        rig.store
            .records(id)
            .iter()
            .any(|(_, record)| matches!(record, Record::Run(run) if matches!(run.phase, mixdog_store::schema::record::RunPhase::Interrupted)))
    };
    eventually_on_awaiting(
        || format!("the stopped turn's end: {:?}", rig.store.records(id)),
        &[&rig.store.committed, turn.handle.stepped()],
        || (!turn.handle.turn_busy() && ended()).then_some(()),
    )
    .await;
    assert!(!rig.store.records(id).iter().any(|(_, record)| matches!(record, Record::Rewind(_))), "nothing is rewound: {:?}", rig.store.records(id));
    let questions = turn.handle.view_items().iter().filter(|item| matches!(item.as_ref(), ThreadItem::UserMessage { .. })).count();
    assert_eq!(questions, 1, "the question stays: {:?}", turn.handle.view_items());
    turn.directory.shutdown().await;
}

fn begins(id: &str) -> StreamEvent {
    StreamEvent::ToolCallStart { id: id.into(), name: "echo".into() }
}

/// A provider that counts its calls anew gives the id of a cut call, which no message holds, to a call of a later process: its
/// row is not the one the retry's call was stored on, though that one is past the rows in view.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_id_given_again_after_a_restart_is_a_row_of_its_own() {
    let script = vec![
        (vec![begins("c1")], Some(CutFault::tool_input())),
        (vec![begins("c2"), tool_call("c2", "echo"), tool_use()], None),
        (vec![StreamEvent::TextDelta("read once".into()), done()], None),
        (vec![begins("c1"), tool_call("c1", "echo"), tool_use()], None),
        (vec![StreamEvent::TextDelta("read twice".into()), done()], None),
    ];
    let CutTurn { rig, directory, id, handle, provider, _workspace: workspace } = start_cut_turn(script, Vec::new()).await;
    until_settled(&handle).await;
    directory.shutdown().await;
    let mut deps = cut_deps(&rig, &provider, workspace.path());
    deps.limits.view_items = 2;
    let reopened = SessionDirectory::new(Arc::new(deps));
    let handle = reopened.open_handle(&id, &CallContext::internal("test")).await.expect("reopen");
    eventually_on_awaiting(|| "the reopen".to_owned(), &[handle.stepped()], || handle.recovered().then_some(())).await;
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "again" } }), "op-2")).await.expect("turn/start");
    eventually_on_awaiting(
        || "the second turn's answer".to_owned(),
        &[handle.stepped()],
        || (handle.header_snapshot()["lastHandoff"] == json!("read twice") && !handle.turn_busy()).then_some(()),
    )
    .await;
    let cards: Vec<(String, Value)> = rig
        .store
        .records(&id)
        .iter()
        .filter_map(|(_, record)| match record {
            Record::Item(item) => match &item.body {
                Slot::Inline(body) => body.pointer("/meta/transcript/provisionalToolCalls").and_then(Value::as_object).cloned(),
                Slot::Blob(_) => None,
            },
            _ => None,
        })
        .flatten()
        .map(|(call, card)| (call, card["itemId"].clone()))
        .collect();
    let calls: Vec<&str> = cards.iter().map(|(call, _)| call.as_str()).collect();
    assert_eq!(calls, ["c2", "c1"]);
    assert!(cards.iter().all(|(_, card)| card.is_string()) && cards[0].1 != cards[1].1, "one id for two rows: {cards:?}");
    reopened.shutdown().await;
}
