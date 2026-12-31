use super::*;

fn lead_auto_clear() -> Value {
    json!({ "enabled": true, "idleMs": 300_000, "minContextPercent": 10 })
}

fn subagent_turns(base_input_tokens: u64, logs_beside: usize) -> CacheTurns {
    CacheTurns { owner: Some("agent"), auto: true, auto_clear: None, base_input_tokens, payload_repeats: 1_000, logs_beside }
}

/// A delegated sub-agent through the production wiring: when its context is at least 10% of its compaction trigger, the
/// second turn's request after a tool wait longer than the transcript tail's five-minute lifetime is compacted before it
/// goes out (the old tool output quoted, the recent call and result kept, a smaller body); the next immediate tool round
/// reuses that write without compacting again; and the same history inside the lifetime goes out whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cache_expiry_a_tool_wait_past_the_tail_lifetime_compacts_the_next_request_before_it_is_sent() {
    let (mut bodies, header) = tool_wait_turns(6 * 60_000, subagent_turns(20_000, LOGS_BESIDE)).await;
    let summaries = bodies.pop().expect("the summary count");
    let text: Vec<String> = bodies.iter().map(|b| b["messages"].to_string()).collect();
    // read the log → grep; its answer; now wait → list; after the wait; the immediate round after it.
    assert_eq!(bodies.len(), 5, "{text:#?}");
    // The old step is 18% of the window: its compaction moves it out by reference and has it summarized, once.
    assert_eq!(summaries, json!(1), "one summary request");
    let (a, b, c) = (&text[2], &text[3], &text[4]);
    assert!(holds_payload(a), "request A carries the old tool output");
    assert!(!holds_payload(b), "request B was compacted before dispatch: {b}");
    assert!(b.contains("Do not repeat archived calls."), "B carries the compaction's handoff reference: {b}");
    assert!(b.contains("now wait") && b.contains("toolu_c2") && b.contains("RECENT-RESULT"), "the recent call and its result are kept: {b}");
    assert!(serde_json::to_vec(&bodies[3]).unwrap().len() < serde_json::to_vec(&bodies[2]).unwrap().len(), "B is smaller than A");
    assert!(!holds_payload(c) && c.contains("RECENT-RESULT") && c.contains("toolu_c3"), "the next round extends B without a second compaction: {c}");
    assert!(header.get("cacheTailBook").is_some_and(|book| !book.is_null()), "the book is persisted on the session: {header}");
}

/// The paired control: the same sub-agent history and tool wait inside the tail's lifetime keeps the old tool output.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cache_expiry_a_tool_wait_inside_the_tail_lifetime_sends_the_transcript_whole() {
    let (mut bodies, _) = tool_wait_turns(60_000, subagent_turns(20_000, LOGS_BESIDE)).await;
    assert_eq!(bodies.pop(), Some(json!(0)), "no summary");
    let text: Vec<String> = bodies.iter().map(|b| b["messages"].to_string()).collect();
    assert_eq!(bodies.len(), 5, "{text:#?}");
    assert!(text[3].contains(OLD_PAYLOAD) && text[4].contains(OLD_PAYLOAD), "nothing was compacted: {text:#?}");
}

/// A fresh host after a persisted checkpoint judges a sub-agent's next request by the stored book: inside the tail's
/// lifetime the transcript goes out whole; past it (the restart drops the expired proof) it is compacted before the
/// first send when context is at least 10% of its compaction trigger.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cache_expiry_a_fresh_host_judges_the_first_send_by_the_persisted_book() {
    let (bodies, _) = first_turn_then_restart(10_000, AfterRestart::Turn, subagent_turns(20_000, LOGS_BESIDE)).await;
    let first = bodies.first().expect("the resumed turn's first request")["messages"].to_string();
    assert!(first.contains(OLD_PAYLOAD) && first.contains("now wait"), "the persisted proof is live: sent whole");
    let (bodies, _) = first_turn_then_restart(6 * 60_000, AfterRestart::Turn, subagent_turns(20_000, LOGS_BESIDE)).await;
    let first = bodies.first().expect("the resumed turn's first request")["messages"].to_string();
    assert!(!holds_payload(&first) && first.contains("now wait"), "compacted before the first send after the restart: {first}");
}

/// What a session's first turn reads, and what its requests measure of its 100,000-token trigger.
#[derive(Clone, Copy)]
struct Read {
    input_tokens: u64,
    payload_repeats: usize,
    logs_beside: usize,
}

/// Next to the trigger, nearly all of it the prompt and the tools.
const SHORT_CHAT: Read = Read { input_tokens: 97_000, payload_repeats: 1, logs_beside: 0 };
/// A conversation a compaction makes smaller.
const LONG_CHAT: Read = Read { input_tokens: 60_000, payload_repeats: 1_000, logs_beside: LOGS_BESIDE };

/// A Lead or delegated session after [`Read`], under the saved `compaction` section in `config` (empty: the default config).
struct NearTrigger {
    world: World,
    id: ThreadId,
    handle: Arc<mixdog_core_session::session::SessionHandle>,
    endpoint: Arc<CacheEndpoint>,
}

impl NearTrigger {
    /// [`Self::after_a_turn`] of the thread `id` (a new task's when none is given) that read `read`.
    async fn after_a_read_of(read: Read, id: Option<&str>, owner: Option<&'static str>, compaction: Value) -> Self {
        let endpoint = Arc::new(CacheEndpoint::with_input_tokens(read.input_tokens).reading_beside(read.logs_beside));
        let clock = Arc::new(Moving(AtomicI64::new(1_700_000_000_000)));
        // A target whose verbatim allowance takes the session's growth: below it no summary starts ahead.
        let config = Arc::new(CacheConfig { auto: true, auto_clear: None, compaction: Mutex::new(compaction), target_tokens: 10_000 });
        let world = turn_world_at(
            cache_adapter(&endpoint),
            Arc::new(NoMcp),
            Vec::new(),
            false,
            None,
            Some(answering_pool(read.payload_repeats)),
            Arc::new(MockFileService::default()),
            true,
            clock,
            config.clone(),
            true,
            None,
        )
        .await;
        let (id, handle) = match id {
            None => started_thread(&world, cache_thread_header(owner)).await,
            Some(id) => {
                let id = ThreadId::from(id);
                let mut header = cache_thread_header(owner);
                header["cwd"] = json!(world.workspace.path());
                world.directory.create_with_id(id.clone(), header.as_object().cloned().unwrap(), json!({})).await.expect("the thread");
                let handle = world.directory.handle(&id).expect("loaded");
                (id, handle)
            }
        };
        let session = Self { world, id, handle, endpoint };
        session.turn(1, "read the log").await;
        session
    }

    /// Turn `n` with `prompt`, returned once it ended.
    async fn turn(&self, n: usize, prompt: &str) {
        let op = format!("op-{n}");
        let completed = || self.world.rig.feeds.frames(self.id.as_str()).into_iter().filter(|(_, m, _)| m == "turn/completed").count();
        let params = json!({ "threadId": self.id, "opId": op, "input": { "prompt": prompt } });
        self.handle.request(request("turn/start", params, &op)).await.expect("turn/start");
        eventually_on_awaiting(|| format!("turn {n}'s end"), &[self.handle.stepped()], || (completed() >= n).then_some(())).await;
    }

    /// Requests the endpoint saw.
    fn sent(&self) -> usize {
        lock(&self.endpoint.bodies).len()
    }

    /// Waits until `done` holds, at most 30 s.
    async fn until(&self, what: &str, done: impl Fn() -> bool) {
        let reached = mixdog_rt::time::timeout(Duration::from_secs(30), async {
            while !done() {
                mixdog_rt::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(reached.is_ok(), "{what}: {} requests sent", self.sent());
    }

    fn idle_prep_at(&self) -> Option<f64> {
        let header = self.handle.header_snapshot();
        self.world.manual.as_ref().expect("the host's manual compaction").idle_prep_at(&self.id, &header)
    }
}

/// With the default config a bot's resting chat has its summary written on the warm fork and held; an ordinary chat asked the
/// same way sends nothing, nor does a bot's whose conversation the auto-clear could not make smaller. `precompute` is off
/// here, so the summary near the trigger takes no part.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bots_resting_chat_writes_its_summary_ahead_by_default_and_an_ordinary_one_does_not() {
    for (id, read, prepares) in [(Some("sess_home_helper"), LONG_CHAT, true), (Some("sess_home_helper"), SHORT_CHAT, false), (None, LONG_CHAT, false)] {
        let chat = NearTrigger::after_a_read_of(read, id, None, json!({ "precompute": false })).await;
        let sent = chat.sent();
        assert_eq!(chat.idle_prep_at().is_some(), id.is_some(), "{id:?}");
        chat.world.manual.as_ref().expect("the host's manual compaction").prepare_idle(&chat.id, &|| true).await;
        assert_eq!(chat.world.store.summary_prep(&chat.id).holds(), prepares, "{id:?}");
        if prepares {
            chat.until("the summary was sent", || chat.sent() == sent + 1).await;
        } else {
            assert_eq!(chat.sent(), sent, "nothing sent");
        }
    }
}

/// The summary of a bot's resting chat stays held through the automatic turns that follow, which send their own requests only,
/// and the auto-clear swaps it in with those turns behind it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bots_resting_summary_is_swapped_in_after_automatic_turns() {
    let chat = NearTrigger::after_a_read_of(LONG_CHAT, Some("sess_home_helper"), None, json!({ "precompute": false })).await;
    let manual = chat.world.manual.as_ref().expect("the host's manual compaction");
    let prep = chat.world.store.summary_prep(&chat.id);
    manual.prepare_idle(&chat.id, &|| true).await;
    chat.until("the summary was written", || prep.unbilled()).await;
    let sent = chat.sent();

    for n in 1..=3 {
        let turn = chat.world.directory.submit_chained_turn(&chat.id, &json!("and now?"), &format!("auto-{n}"), 0, &[], &serde_json::Map::new(), "").await;
        assert_eq!(turn.expect("accepted").await.expect("settled").status, "completed");
        assert!(prep.holds(), "automatic turn {n}");
    }
    assert_eq!(chat.sent(), sent + 3, "the automatic turns' answers only");

    let cleared = manual.compact(&chat.id, "auto_clear", true, false, &mixdog_agent::cancel::Cancel::new()).await.expect("compacted");
    let cleared = cleared.expect("a result");
    assert_eq!(cleared["preparedSummary"], json!(true), "{cleared}");
    assert_eq!(chat.sent(), sent + 3, "no summary is paid for again");
}

/// A compaction for an heir that is stopped halfway has the request that was answered in the usage log, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_compaction_for_an_heir_books_what_was_answered() {
    let chat = NearTrigger::after_a_read_of(SHORT_CHAT, None, None, json!({ "precompute": false })).await;
    let manual = chat.world.manual.as_ref().expect("the host's manual compaction");
    let rows: Vec<Value> = (0..30)
        .flat_map(|n| {
            let words = |by: &str| format!("{by} {n} {}", "some more words ".repeat(700));
            [json!({ "role": "user", "content": words("ask") }), json!({ "role": "assistant", "content": words("answer") })]
        })
        .collect();
    let before = chat.sent();
    chat.endpoint.answers.store(1, std::sync::atomic::Ordering::SeqCst);
    let pass = manual.compact_for_heir(&chat.id, &rows, 100_000, true, None);
    tokio::select! {
        done = pass => panic!("not stopped: {done:?}"),
        // Four are out at once: the fifth goes out once the one that is answered was read.
        () = chat.until("a fifth request", || chat.sent() > before + 4) => {}
    }
    chat.world.gateway.flush_final().await;
    let written = crate::run_host::fixture_fs::read_to_string(chat.world.gateway.store_path()).unwrap_or_default();
    assert_eq!(written.matches("\"requestKind\":\"summary-isolated\"").count(), 1, "{written}");
}

/// A cold side question on an idle Lead session answers on the session's transcript without compacting it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cache_expiry_a_cold_side_question_on_a_lead_session_answers_without_compacting() {
    let lead = CacheTurns { owner: None, auto: true, auto_clear: Some(lead_auto_clear()), base_input_tokens: 10, payload_repeats: 1_000, logs_beside: 0 };
    let (bodies, answer) = first_turn_then_restart(6 * 60_000, AfterRestart::SideQuestion, lead).await;
    let answer = answer.expect("an answer");
    assert_eq!(answer["text"], "done", "the question was asked and answered: {answer}");
    assert_eq!(bodies.len(), 1, "one side request: {bodies:#?}");
    let sent = bodies[0]["messages"].to_string();
    assert!(sent.contains("what did the log say?"), "the side question rides the request: {sent}");
    assert!(sent.contains(OLD_PAYLOAD), "Lead side question does not compact on an expired cache: {sent}");
}

/// A large Lead chat (at least 10% of its compaction trigger) left idle past `idleMs` is compacted by idle auto-clear
/// before the next send starts. The old tool output stays under grep's offload threshold: an offloaded one leaves only
/// its preview, which no compaction reduces.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cache_expiry_a_large_idle_lead_chat_is_compacted_by_idle_auto_clear_before_the_next_send() {
    let (bodies, _) = idle_lead_turns(10 * 60_000, 20_000, LOGS_BESIDE, lead_auto_clear()).await;
    let text: Vec<String> = bodies.iter().map(|b| b["messages"].to_string()).collect();
    assert!(bodies.len() >= 3, "turn 1 and turn 2 ran: {text:#?}");
    assert!(!holds_payload(&text[2]), "large idle Lead chat was compacted before turn 2 started: {}", text[2]);
    assert!(text[2].contains("now wait"), "turn 2 runs on the compacted transcript: {}", text[2]);
}

/// A running Lead turn resuming after a long agent/tool wait past both `idleMs` and the cache tail is never compacted
/// between tool rounds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cache_expiry_a_lead_turn_resuming_after_a_long_agent_wait_is_not_compacted() {
    let lead = CacheTurns { owner: None, auto: true, auto_clear: Some(lead_auto_clear()), base_input_tokens: 20_000, payload_repeats: 4_000, logs_beside: 0 };
    let (mut bodies, _) = tool_wait_turns(6 * 60_000, lead).await;
    assert_eq!(bodies.pop(), Some(json!(0)), "no summary");
    let text: Vec<String> = bodies.iter().map(|b| b["messages"].to_string()).collect();
    assert_eq!(bodies.len(), 5, "{text:#?}");
    assert!(text[2].contains(OLD_PAYLOAD), "request A carries the old tool output");
    assert!(text[3].contains(OLD_PAYLOAD) && text[4].contains(OLD_PAYLOAD), "Lead turn resuming after a long wait is not compacted mid-turn: {text:#?}");
}
