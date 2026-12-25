//! A turn's rounds: stop hooks, steering, output limits, empty turns, pause and refusals.

use super::*;

/// The store's history after a rewrite the run did not make, at that history's generation; counts its reloads.
struct Rewritten(Mutex<u32>);

#[async_trait]
impl StoredHistory for Rewritten {
    async fn reload(&self) -> Result<(Vec<AgentMessage>, u64), String> {
        *self.0.lock().unwrap() += 1;
        Ok((vec![AgentMessage::user("compacted: go")], 3))
    }
}

#[tokio::test]
async fn tool_round_then_final_text() {
    let h = Harness::new(vec![
        turn(vec![text("looking"), call("c1", "echo", json!({"a": 1})), done(StopReason::ToolUse)]),
        turn(vec![text("all done"), done(StopReason::EndTurn)]),
    ]);
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "all done");
    assert_eq!(output.iterations, 2);
    assert_eq!(output.tool_calls_total, 1);
    assert_eq!(dump(&output.transcript), ["user:go", "assistant[echo#c1]:looking", "tool#c1(Normal):echo:{\"a\":1}",]);
    let second = &h.provider.requests()[1];
    assert_eq!(wire_dump(second), ["User:go", "Assistant:looking", "Tool:echo:{\"a\":1}"]);
    // the assistant turn with calls and each result reached the sink in order
    assert_eq!(h.sink.committed.lock().unwrap().len(), 2);
}

/// A request the cache owner refuses as stale (its transcript predates a rewrite this run did not make) is never stamped
/// again and resent: the run goes on from the history the store holds, with that history's generation on its request.
#[tokio::test]
async fn a_stale_request_goes_on_from_the_stored_history_at_its_generation() {
    use mixdog_core_api::domain::cache_tail::{TailGateHandle, TailRefusal};
    let h = Harness::new(vec![Attempt::Reject(ProviderError::tail_refused(TailRefusal::Stale)), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let history = Arc::new(Rewritten(Mutex::new(0)));
    let mut config = config();
    config.options.tail_gate = Some(TailGateHandle(Arc::new(NoBook)));
    config.options.tail_generation = Some(1);
    let retired = serde_json::from_value(serde_json::json!({
        "compatResponses": { "previousResponseId": "resp_retired", "store": true, "seenMessageCount": 1 }
    }))
    .unwrap();
    config.options.provider_state = Some(retired);
    config.history = Some(history.clone());
    let output = finish(h.run(config, vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "ok");
    assert_eq!(*history.0.lock().unwrap(), 1, "reloaded once");
    let requests = h.provider.requests();
    assert_eq!((wire_dump(&requests[0]), requests[0].options.tail_generation), (vec!["User:go".to_owned()], Some(1)));
    assert_eq!(
        (wire_dump(&requests[1]), requests[1].options.tail_generation),
        (vec!["User:compacted: go".to_owned()], Some(3)),
        "the stored history, at its own generation"
    );
    assert!(requests[0].options.provider_state.is_some());
    assert!(requests[1].options.provider_state.is_none(), "the rebuilt history cannot reuse an anchor into the retired transcript");
}

/// A history another writer rewrote after a send of this run settled is a rewrite the prefix guard is told of: the shorter
/// reloaded history is sent, not refused as one that shrank.
#[tokio::test]
async fn a_history_reloaded_after_a_settled_send_is_sent() {
    use mixdog_core_api::domain::cache_tail::{TailGateHandle, TailRefusal};
    let h = Harness::new(vec![
        turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]),
        Attempt::Reject(ProviderError::tail_refused(TailRefusal::Stale)),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let mut config = config();
    config.options.tail_gate = Some(TailGateHandle(Arc::new(NoBook)));
    config.options.tail_generation = Some(1);
    config.history = Some(Arc::new(Rewritten(Mutex::new(0))));
    let output = finish(h.run(config, vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "ok");
    assert_eq!(wire_dump(&h.provider.requests()[2]), ["User:compacted: go"]);
}

/// A Stop hook's block continues the turn (owner-approved difference from Node, B-5): the answer is kept, the reason
/// reaches the model as a hook note, and the next ask says `stop_hook_active`.
#[tokio::test]
async fn a_stop_block_continues_the_turn_with_its_reason() {
    let mut h = Harness::new(vec![turn(vec![text("first"), done(StopReason::EndTurn)]), turn(vec![text("second"), done(StopReason::EndTurn)])]);
    let hook = Arc::new(StopHook::new(1, "run the tests"));
    h.hooks = Some(hook.clone());
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.iterations, 2);
    assert_eq!(*hook.asked.lock().unwrap(), [false, true]);
    assert_eq!(*hook.settled.lock().unwrap(), [true, false]);
    let second = wire_dump(&h.provider.requests()[1]);
    assert_eq!(second[..2], ["User:go", "Assistant:first"]);
    assert!(second[2].contains("Stop hook: run the tests"), "{second:?}");
}

/// A hook that never stops blocking is cut off after eight continuations, with a warning.
#[tokio::test]
async fn stop_continuations_are_capped_per_turn() {
    let mut h = Harness::new((0..10).map(|n| turn(vec![text(&format!("t{n}")), done(StopReason::EndTurn)])).collect());
    let hook = Arc::new(StopHook::new(usize::MAX, "again"));
    h.hooks = Some(hook.clone());
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.iterations, 9);
    assert_eq!(hook.asked.lock().unwrap().len(), 9);
    // The ninth block is past the cap: the loop ends the turn and tells the hooks so.
    let settled = hook.settled.lock().unwrap().clone();
    assert_eq!((settled.len(), settled[..8].iter().all(|c| *c), settled[8]), (9, true, false));
    let warned = h.observer.events().iter().any(|e| {
        matches!(
            e,
            RunEvent::Stage(Stage::CodedNotice { tone: Tone::Warn, message, notice })
                if message.contains("Stop hook") && notice.code == "stop-hook-limit-reached"
        )
    });
    assert!(warned);
}

/// A turn that ends where it cannot go on (here a second refusal) still asks the Stop hooks once;
/// their block is ignored with a warning and the turn ends (B-5: every completed turn fires Stop).
#[tokio::test]
async fn a_turn_ending_on_a_refusal_asks_the_stop_hooks_once_and_ignores_a_block() {
    let mut h = Harness::new(vec![turn(vec![text("no"), done(StopReason::Refusal)]), turn(vec![text("still no"), done(StopReason::Refusal)])]);
    let hook = Arc::new(StopHook::new(usize::MAX, "go on"));
    h.hooks = Some(hook.clone());
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.iterations, 2);
    assert_eq!(*hook.asked.lock().unwrap(), [false]);
    assert_eq!(*hook.settled.lock().unwrap(), [false], "a block of a turn that cannot go on ends it");
    let warned = h.observer.events().iter().any(|e| {
        matches!(
            e,
            RunEvent::Stage(Stage::CodedNotice { tone: Tone::Warn, message, notice })
                if message.contains("cannot go on") && notice.code == "stop-hook-cannot-continue" && notice.detail.as_deref() == Some("go on")
        )
    });
    assert!(warned);
}

/// The host's request hook runs before every provider attempt of the turn, once per request.
#[tokio::test]
async fn the_request_hook_runs_before_each_provider_attempt() {
    let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let begun = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut config = config();
    let counter = begun.clone();
    config.request_begin = Some(Arc::new(move || {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    finish(h.run(config, vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(h.provider.requests().len(), 2);
    assert_eq!(begun.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn provider_state_is_sent_updated_by_the_provider_and_handed_back() {
    use mixdog_core_api::domain::provider::ProviderState;
    // An empty reported state means "clear"; it is still a reported change.
    let h = Harness::new(vec![
        turn(vec![Step::Event(StreamEvent::ProviderState(ProviderState::default())), call("c1", "echo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let mut cfg = config();
    cfg.options.provider_state = None;
    let output = finish(h.run(cfg, vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    let requests = h.provider.requests();
    assert_eq!(requests[0].options.provider_state, None);
    assert_eq!(requests[1].options.provider_state, Some(ProviderState::default()));
    assert_eq!(output.provider_state, Some(ProviderState::default()));

    // No report: nothing to save.
    let h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.provider_state, None);
}

#[tokio::test]
async fn steering_enters_after_the_tool_batch_and_before_the_next_request() {
    let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    h.steer.push(DrainStage::PreSend, "  also check b ");
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(dump(&output.transcript), ["user:go", "assistant[echo#c1]:", "tool#c1(Normal):echo:{}", "user<Steering>:also check b",]);
    let second = &h.provider.requests()[1];
    let last = second.messages.last().unwrap();
    assert_eq!(last.source, Some(MessageSource::Steering));
    let injected = h
        .observer
        .events()
        .into_iter()
        .find_map(|e| match e {
            RunEvent::SteerInjected(s) => Some(s),
            _ => None,
        })
        .expect("steer event");
    assert_eq!(injected.ids, ["q1"]);
    // The second id of the run: the assistant message that called the tool took the first.
    assert_eq!(injected.message_id, "m2");
    assert_eq!(output.transcript[1].message_id.as_deref(), Some("m1"), "the message the run keeps has the id its row is stored under");
}

#[tokio::test]
async fn sleep_tool_batch_drains_next_steering_but_leaves_later_queued() {
    for tool_name in ["sleep", "srv/sleep"] {
        let h = Harness::new(vec![turn(vec![call("c1", tool_name, json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
        h.steer.push_at(DrainStage::PreSend, Priority::Later, "run after this task");
        h.steer.push_at(DrainStage::PreSend, Priority::Next, "urgent follow-up");
        let output = finish(h.run(config(), vec![Echo::named(tool_name)], vec![AgentMessage::user("go")])).await;
        assert_eq!(
            dump(&output.transcript),
            ["user:go", &format!("assistant[{tool_name}#c1]:"), "tool#c1(Normal):echo:{}", "user<Steering>:urgent follow-up"],
            "{tool_name}"
        );
        let remaining: Vec<_> = h.steer.0.lock().unwrap().iter().map(|(_, priority, entry)| (*priority, entry.content.clone())).collect();
        assert_eq!(remaining, vec![(Priority::Later, Content::Text("run after this task".into()))], "{tool_name}");
    }
}

#[tokio::test]
async fn terminal_steering_keeps_the_ended_answer_and_resumes() {
    let h = Harness::new(vec![turn(vec![text("first"), done(StopReason::EndTurn)]), turn(vec![text("second"), done(StopReason::EndTurn)])]);
    h.steer.push(DrainStage::Terminal, "one more thing");
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(dump(&output.transcript), ["user:go", "assistant:first", "user<Steering>:one more thing"]);
    // the caller gets every segment, history keeps the terminal one
    assert_eq!(output.response.content, "first\n\nsecond");
    assert_eq!(output.response.history_text(), "second");
}

#[tokio::test]
async fn output_limit_ladder_escalates_once_then_resumes_then_ends() {
    let cut = |t: &str| turn(vec![text(t), done(StopReason::MaxTokens)]);
    let h = Harness::new(vec![cut("aa"), cut("bb"), turn(vec![text("cc"), done(StopReason::EndTurn)])]);
    let mut cfg = config();
    cfg.escalated_max_output_tokens = Some(8_000);
    let output = finish(h.run(cfg, vec![], vec![AgentMessage::user("go")])).await;
    let requests = h.provider.requests();
    assert_eq!(requests[0].options.max_output_tokens_override, None);
    // first cut: same transcript, higher limit, nothing appended
    assert_eq!(requests[1].options.max_output_tokens_override, Some(8_000));
    assert_eq!(wire_dump(&requests[1]), ["User:go"]);
    // second cut: partial kept, resume prompt appended, no override
    assert_eq!(requests[2].options.max_output_tokens_override, None);
    assert_eq!(requests[2].messages.len(), 3);
    assert_eq!(
        dump(&output.transcript),
        [
            "user:go",
            "assistant:bb",
            "user<MaxOutputRecovery>:[mixdog-runtime] Output token limit hit. Resume directly — no apology, no recap. Pick up exactly where you left off, and break the remaining work into smaller pieces."
        ]
    );
    assert_eq!(output.response.content, "bbcc");
    assert_eq!(output.response.history_text(), "cc");
}

#[tokio::test]
async fn output_limit_ladder_ends_with_the_visible_notice() {
    let cut = |t: &str| turn(vec![text(t), done(StopReason::MaxTokens)]);
    let h = Harness::new(vec![cut("a"), cut("b"), cut("c"), cut("d")]);
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.max_output_recovery_attempts, Some(3));
    assert!(
        output.response.content.ends_with("d\n\n[mixdog-runtime] The model hit its output limit and the response stayed truncated after 3 recovery attempts.")
    );
    assert_eq!(output.termination, Some(mixdog_agent::response::Termination::Truncated));
}

#[tokio::test]
async fn empty_turns_are_nudged_three_times_then_end_empty() {
    let empty = || turn(vec![done(StopReason::EndTurn)]);
    let h = Harness::new(vec![empty(), empty(), empty(), empty()]);
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.termination, Some(mixdog_agent::response::Termination::Empty));
    let dumped = dump(&output.transcript);
    assert_eq!(dumped.len(), 4);
    assert_eq!(dumped[3], "user:[mixdog-runtime] Empty response (3/3). Return final text, or use tools only for required evidence still missing.");
}

/// A turn only the runtime's notices started may end without an answer: it is sent once, nudged by nothing, and leaves no row,
/// whether it reasoned or not. A steered prompt, or a result an agent was to report, brings the nudges back.
#[tokio::test]
async fn a_turn_only_notices_started_may_end_without_an_answer() {
    use mixdog_agent::notice_turn::NoticeTurn;
    use mixdog_agent::response::Termination;
    let notice =
        |id: &str| json!({ "role": "user", "content": "notice", "meta": { "source": "task-notification", "transcript": { "consumedExecutionIds": [id] } } });
    let (check_in, ended) = (notice("task-1:check-in:5"), notice("task-1"));
    let empty = || turn(vec![done(StopReason::EndTurn)]);
    let started = |h: &Harness, row: &JsonValue, agent: bool| {
        h.run(config(), vec![], vec![AgentMessage::sourced(Source::TaskNotification, "notice")]).with_notice_turn(NoticeTurn::started_by([row], agent))
    };
    for (row, agent) in [(&check_in, false), (&check_in, true), (&ended, false)] {
        for script in [empty(), turn(vec![Step::Event(StreamEvent::ReasoningDelta("still building".into())), done(StopReason::EndTurn)])] {
            let h = Harness::new(vec![script]);
            let output = finish(started(&h, row, agent)).await;
            assert_eq!((output.termination, output.transcript.len(), h.provider.requests().len()), (Some(Termination::Quiet), 1, 1), "{row} {agent}");
            assert!(h.provider.requests()[0].options.may_end_empty, "no wire asks again for an answer");
        }
    }
    // What it wrote to the user beside a call is an answer; a call alone, or with thinking, is none.
    let calls = |said: Vec<StreamEvent>| turn(said.into_iter().map(Step::Event).chain([call("c1", "echo", json!({})), done(StopReason::ToolUse)]).collect());
    for (said, quiet) in
        [(vec![], true), (vec![StreamEvent::ReasoningDelta("hm".into())], true), (vec![StreamEvent::TextDelta("the build broke".into())], false)]
    {
        let h = Harness::new(vec![calls(said), empty(), empty(), empty(), empty()]);
        let output = finish(started(&h, &check_in, false)).await;
        assert_eq!(output.termination == Some(Termination::Quiet), quiet, "{:?}", output.termination);
    }
    let h = Harness::new(vec![empty(), empty(), empty(), empty()]);
    assert_eq!(finish(started(&h, &ended, true)).await.termination, Some(Termination::Empty), "an agent owes the report of its task");
    let stops = [Some(StopReason::ContentFilter), Some(StopReason::ToolUse), Some(StopReason::Other("reasoning_deadline_exceeded".into())), None];
    for stop in stops {
        let cut = || turn(vec![Step::Event(StreamEvent::Completed { stop: stop.clone(), pricing_model: None, request_ms: None })]);
        let h = Harness::new(vec![cut(), cut(), cut(), cut()]);
        assert_ne!(finish(started(&h, &check_in, false)).await.termination, Some(Termination::Quiet), "{stop:?} ends no turn");
    }
    let h = Harness::new(vec![empty(), empty(), turn(vec![text("on it"), done(StopReason::EndTurn)])]);
    h.steer.push(DrainStage::Terminal, "and the docs?");
    let output = finish(started(&h, &check_in, false)).await;
    assert_eq!((output.termination, output.response.content.as_str()), (None, "on it"), "the steered prompt is answered");
    let asked: Vec<bool> = h.provider.requests().iter().map(|request| request.options.may_end_empty).collect();
    assert_eq!(asked, [true, false, false]);
}

#[tokio::test]
async fn pause_turn_continues_in_the_same_turn() {
    let h = Harness::new(vec![turn(vec![text("part"), done(StopReason::Other("pause_turn".into()))]), turn(vec![text("rest"), done(StopReason::EndTurn)])]);
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.provider_continuations, 1);
    assert_eq!(dump(&output.transcript), ["user:go", "assistant:part"]);
    assert_eq!(output.response.content, "part\n\nrest");
}

#[tokio::test]
async fn refusal_gets_one_recovery_prompt_then_ends() {
    let refuse = || turn(vec![done(StopReason::Refusal)]);
    let h = Harness::new(vec![refuse(), refuse()]);
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.termination, Some(mixdog_agent::response::Termination::Refusal));
    let dumped = dump(&output.transcript);
    assert_eq!(dumped.len(), 2);
    assert!(dumped[1].starts_with("user<RefusalRecovery>:[mixdog-runtime] The previous completion was refused"));
}
