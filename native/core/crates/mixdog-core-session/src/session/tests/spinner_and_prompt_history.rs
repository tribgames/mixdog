//! The spinner's stages and the prompt history.

use super::*;

/// The Rig's Goal timers fire at their time on the test runtime's clock (here paused, so exactly),
/// and a cancelled one never fires.
#[tokio::test(start_paused = true)]
async fn the_rigs_goal_timers_follow_the_test_clock_and_cancel() {
    use std::sync::atomic::Ordering::SeqCst;

    use mixdog_core_goal::goal::GoalTimers;
    use mixdog_core_goal::goal::TimerKind;

    let fired = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (due, never) = (fired.clone(), fired.clone());
    let timers = super::super::testing::RigGoalTimers;
    let _due = timers.after(
        TimerKind::Deadline,
        60_000.0,
        Box::new(move || {
            due.fetch_add(1, SeqCst);
        }),
    );
    let cancelled = timers.after(
        TimerKind::Warning,
        30_000.0,
        Box::new(move || {
            never.fetch_add(10, SeqCst);
        }),
    );
    cancelled.cancel();
    mixdog_rt::time::sleep(Duration::from_secs(59)).await;
    assert_eq!(fired.load(SeqCst), 0, "not before its time");
    mixdog_rt::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(fired.load(SeqCst), 1, "the due one fired once; the cancelled one never");
}

#[tokio::test(start_paused = true)]
async fn prompt_history_follows_todays_derivation_and_updates_incrementally() {
    let rig = Rig::new();
    rig.set_script(echo());
    let file = rig.prompts.file("/ws").expect("history file");
    crate::session::fixture_fs::write(&file, br#"{"version":1,"entries":["older","one"]}"#);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    eventually_on!(&[&handle.cell.stepped], || (prompt_list(&handle) == ["one", "older"]).then_some(())).await;

    turn(&handle, "two", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    turn(&handle, "  one  ", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 4).then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || (prompt_list(&handle) == ["one", "two", "older"]).then_some(())).await;
    // The persisted history of the cwd took both submits (`appendPromptHistory`), written behind
    // the window (`WRITE_BEHIND_MS`) after the last of them.
    let want = json!({ "version": 1, "entries": ["older", "two", "one"] });
    tokio::time::advance(Duration::from_millis(super::super::prompt_history::WRITE_BEHIND_MS)).await;
    let saved = eventually_on!(&[&*rig.prompts_wrote], || {
        let text = crate::session::fixture_fs::read_to_string(&file).ok()?;
        serde_json::from_str::<Value>(&text).ok().filter(|saved| *saved == want)
    })
    .await;
    assert_eq!(saved, want);

    let updates: Vec<Value> = rig
        .feeds
        .frames(handle.id.as_str())
        .into_iter()
        .filter(|(_, method, _)| method == "thread/promptHistory/updated")
        .map(|(_, _, params)| params["value"].clone())
        .collect();
    assert!(updates.contains(&json!({ "kind": "added", "prompt": "two" })));
    assert!(updates.contains(&json!({ "kind": "added", "prompt": "one" })));

    // Rewind to the second prompt: its text returns to the composer and leaves the list.
    let second = handle.cell.view.load_full().items[2].id().clone();
    let reply = handle.request(request("thread/rewind", json!({ "threadId": handle.id, "opId": "op-3", "itemId": second }), "op-3")).await.expect("rewind");
    let Reply::Value(value) = reply else { panic!() };
    assert_eq!(value["text"], "one");
    eventually_on!(&[&handle.cell.stepped], || (rows(&handle).len() == 2).then_some(())).await;
    assert_eq!(prompt_list(&handle), ["two", "older"]);
    let frames = rig.feeds.frames(handle.id.as_str());
    let reset = frames.iter().find(|(_, method, _)| method == "thread/historyReset").expect("historyReset");
    assert_eq!(reset.2["hasOlder"], false);
    assert_eq!(
        frames.iter().rev().find(|(_, method, _)| method == "thread/promptHistory/updated").map(|(_, _, p)| p["value"].clone()),
        Some(json!({ "kind": "replaced", "prompts": ["two", "older"] }))
    );
}

/// A bot's round trips with a target start over on a person's own message in its home (#529): the session tells of the message a
/// client's composer sent, started or queued, and of no kickoff and no message a sender inside the core submits.
#[tokio::test(start_paused = true)]
async fn a_persons_own_message_is_told_and_a_kickoff_or_an_internal_submission_is_not() {
    #[derive(Default)]
    struct Typed(Mutex<Vec<String>>);
    impl super::super::TurnStarts for Typed {
        fn turn_started(&self, _: &ThreadId, _: &mixdog_core_api::ids::TurnId) {}
        fn person_typed(&self, thread: &ThreadId) {
            self.0.lock().unwrap().push(thread.as_str().to_owned());
        }
    }

    let rig = Rig::new();
    let typed = Arc::new(Typed::default());
    assert!(rig.turn_starts.bind(typed.clone()).is_ok());
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let start = |prompt: &str, op: &'static str, options: Value| {
        request("turn/start", json!({ "threadId": handle.id, "opId": op, "input": { "prompt": prompt, "options": options } }), op)
    };
    handle.request(start("greet the user", "op-1", json!({ "clientSubmissionId": "sub-k", "kickoff": true }))).await.expect("started");
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let mut internal = start("from a routine", "op-2", json!({}));
    internal.ctx = CallContext::internal("test");
    handle.request(internal).await.expect("started");
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert!(typed.0.lock().unwrap().is_empty(), "nobody typed these");

    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let held = gate.clone();
    rig.set_script(Arc::new(move |_| {
        let held = held.clone();
        Box::pin(async move {
            held.acquire().await.expect("the gate stays open").forget();
            RunOutcome::Completed(Default::default())
        })
    }));
    turn(&handle, "typed", "op-3").await;
    assert_eq!(*typed.0.lock().unwrap(), [handle.id.as_str().to_owned()]);
    assert_eq!(turn(&handle, "typed while it runs", "op-4").await["kind"], "queued");
    assert_eq!(typed.0.lock().unwrap().len(), 2, "a message queued behind the running turn is told too");
    gate.add_permits(2);
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
}

/// A kickoff pushes no user row in Node (drain.mjs `renderBatchItems` skips `suppressDisplay`), so it never reaches the prompt
/// history, neither the session's list nor the cwd's file (recorded: `running-runtime-turn`'s states keep `promptHistoryList` empty).
#[tokio::test(start_paused = true)]
async fn a_kickoff_stays_out_of_the_prompt_history() {
    let rig = Rig::new();
    let file = rig.prompts.file("/ws").expect("history file");
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-1", "input": { "prompt": "greet the user", "options": { "clientSubmissionId": "sub-k", "kickoff": true } } }),
            "op-1",
        ))
        .await
        .expect("started");
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    turn(&handle, "typed", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && prompt_list(&handle) == ["typed"]).then_some(())).await;
    tokio::time::advance(Duration::from_millis(super::super::prompt_history::WRITE_BEHIND_MS)).await;
    let want = json!({ "version": 1, "entries": ["typed"] });
    let saved = eventually_on!(&[&*rig.prompts_wrote], || {
        let text = crate::session::fixture_fs::read_to_string(&file).ok()?;
        serde_json::from_str::<Value>(&text).ok().filter(|saved| *saved == want)
    })
    .await;
    assert_eq!(saved, want);
    let added: Vec<Value> = rig
        .feeds
        .frames(handle.id.as_str())
        .into_iter()
        .filter(|(_, method, _)| method == "thread/promptHistory/updated")
        .map(|(_, _, params)| params["value"].clone())
        .collect();
    assert_eq!(added, vec![json!({ "kind": "added", "prompt": "typed" })]);
}

/// The spinner follows a tool batch as Node's turn sets it: `tool-use` as the batch opens (`openToolCalls`,
/// `closeThinkingForToolBatch`), `tool-approval` while a call waits for the person (`approveToolRequest`), `requesting` once the
/// batch is over (`onToolPhaseCompleted`; recorded: `running-approval-pending`'s states show `tool-approval`, then `tool-use`).
#[tokio::test(start_paused = true)]
async fn the_spinner_follows_a_tool_batch() {
    use super::super::run::CallMark;
    let rig = Rig::new();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            for mark in [CallMark::Streaming, CallMark::ToolCall, CallMark::ToolApproval, CallMark::ToolPhaseCompleted] {
                run.port.call_mark(mark).await.expect("shown");
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "use a tool", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let mut modes: Vec<String> = Vec::new();
    for (_, method, params) in rig.feeds.frames(handle.id.as_str()) {
        if method != "thread/runtime/updated" {
            continue;
        }
        if let Some(mode) = params["value"]["spinner"]["mode"].as_str()
            && modes.last().map(String::as_str) != Some(mode)
        {
            modes.push(mode.to_owned());
        }
    }
    assert_eq!(modes, ["requesting", "responding", "tool-use", "tool-approval", "requesting"]);
}

/// A batch holding a `task wait` (no card of its own) shows as the spinner's `task-wait` until the wait settles, then `tool-use`
/// again (`taskWaitSpinnerMode`, `refreshTaskWaitSpinner`): the turn reads as waiting, not thinking.
#[tokio::test(start_paused = true)]
async fn the_spinner_shows_a_task_wait_until_it_settles() {
    use super::super::run::CallMark;
    let rig = Rig::new();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            for mark in [CallMark::ToolCall, CallMark::TaskWait(true), CallMark::TaskWait(false), CallMark::ToolPhaseCompleted] {
                run.port.call_mark(mark).await.expect("shown");
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "wait on a task", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let mut modes: Vec<String> = Vec::new();
    for (_, method, params) in rig.feeds.frames(handle.id.as_str()) {
        if method != "thread/runtime/updated" {
            continue;
        }
        if let Some(mode) = params["value"]["spinner"]["mode"].as_str()
            && modes.last().map(String::as_str) != Some(mode)
        {
            modes.push(mode.to_owned());
        }
    }
    assert_eq!(modes, ["requesting", "tool-use", "task-wait", "tool-use", "requesting"]);
}

/// The live speed is the turn's billed output over its calls' request time (`spinner.turnSpeed`): every token a call was
/// billed (hidden thinking, a tool's arguments), whatever of it streamed and however bunched, and a turn counts its own calls
/// only, not the session's earlier ones.
#[tokio::test(start_paused = true)]
async fn the_live_speed_is_the_turns_billed_output_over_its_request_time() {
    let turns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rig = Rig::new();
    rig.set_script(Arc::new(move |run| {
        let turn = turns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let calls: &[(u64, u64)] = if turn == 0 { &[(900, 9000)] } else { &[(1100, 10_000), (330, 4000)] };
            for &(output, request_ms) in calls {
                let report = crate::session::UsageReport {
                    iteration: 1,
                    usage: mixdog_core_api::domain::provider::Usage { input_tokens: 10, output_tokens: output, ..Default::default() },
                    model: "m".into(),
                    requested_model: "m".into(),
                    delta_tool_calls: 0,
                    request_ms,
                    delta_prompt: 10,
                    send_tools: Default::default(),
                    reasoning_tokens: None,
                    reasoning_tokens_complete: false,
                    outgoing: Vec::new().into(),
                    sent_at_ms: 0,
                    input_excludes_cache: false,
                    tail_book: None,
                };
                run.port.usage(report).await.expect("the call's usage");
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "first", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    turn(&handle, "second", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(
        turn_speeds(&rig, handle.id.as_str()),
        [json!({ "outputTokens": 900.0, "ms": 9000.0 }), json!({ "outputTokens": 1100.0, "ms": 10_000.0 }), json!({ "outputTokens": 1430.0, "ms": 14_000.0 }),]
    );
}

/// Each distinct `spinner.turnSpeed` the thread published, in order.
fn turn_speeds(rig: &Rig, thread: &str) -> Vec<Value> {
    spinner_values(rig, thread, "turnSpeed").into_iter().filter(Value::is_object).collect()
}

/// Each distinct value of the spinner's `key` the thread published, in order; a frame without it is skipped.
fn spinner_values(rig: &Rig, thread: &str, key: &str) -> Vec<Value> {
    rig.feeds
        .frames(thread)
        .into_iter()
        .filter(|(_, method, _)| method == "thread/runtime/updated")
        .map(|(_, _, params)| params["value"]["spinner"][key].clone())
        .filter(|value| !value.is_null())
        .fold(Vec::new(), |mut seen, value| {
            if seen.last() != Some(&value) {
                seen.push(value);
            }
            seen
        })
}

/// A thinking block that shows no text opens the spinner's thinking clock from the call's request, and output that follows
/// closes it; the live output count estimates a tool call's streamed arguments and keeps its estimate when the call's bill
/// comes in below it.
#[tokio::test(start_paused = true)]
async fn hidden_thinking_runs_the_clock_and_the_live_count_keeps_its_estimate() {
    use super::super::run::CallMark;
    let rig = Rig::new();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port.call_mark(CallMark::Thinking).await.expect("shown");
            run.port.call_mark(CallMark::ToolArgs(ascii(400))).await.expect("shown");
            run.port.usage(billed_output(1, 60)).await.expect("the call's usage");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "think, then call a tool", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let segments = spinner_values(&rig, handle.id.as_str(), "thinkingSegmentStartedAt");
    assert!(segments.len() == 1 && segments[0].is_number(), "the hidden block opened one segment: {segments:?}");
    let totals = spinner_values(&rig, handle.id.as_str(), "thinkingAccumulatedMs");
    assert!(!totals.is_empty() && totals.iter().all(Value::is_number), "the clock's total is published: {totals:?}");
    assert_eq!(spinner_values(&rig, handle.id.as_str(), "liveOutputTokens"), [json!(100)], "a bill below the estimate lowers nothing");
    assert_eq!(spinner_values(&rig, handle.id.as_str(), "outputTokens").last(), Some(&json!(60)), "the turn's billed output is still told");
}

/// What `chars` ASCII characters of streamed output count.
fn ascii(chars: usize) -> u64 {
    mixdog_js::token_estimate::token_units(&"a".repeat(chars))
}

/// A usage report of one call billed `output_tokens`.
fn billed_output(iteration: u32, output_tokens: u64) -> crate::session::UsageReport {
    crate::session::UsageReport {
        iteration,
        usage: mixdog_core_api::domain::provider::Usage { input_tokens: 10, output_tokens, ..Default::default() },
        model: "m".into(),
        requested_model: "m".into(),
        delta_tool_calls: 1,
        request_ms: 900,
        delta_prompt: 10,
        send_tools: Default::default(),
        reasoning_tokens: None,
        reasoning_tokens_complete: false,
        outgoing: Vec::new().into(),
        sent_at_ms: 0,
        input_excludes_cache: false,
        tail_book: None,
    }
}

/// The live count is what the turn's calls streamed (reasoning, text and tool-call arguments), priced by its script, until a
/// call's bill: a higher one raises it, a lower one takes nothing back.
#[tokio::test(start_paused = true)]
async fn the_live_count_estimates_what_streamed_and_takes_a_higher_bill() {
    use super::super::run::CallMark;
    let rig = Rig::new();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let reasoning = ItemId::from("r1".to_owned());
            let item = ThreadItem::Reasoning { id: reasoning.clone(), summary: Vec::new(), content: Vec::new(), meta: Default::default() };
            run.port.item_started(item).await.expect("started");
            run.port.reasoning_delta(reasoning, "한".repeat(400)).await.expect("reasoning streams");
            run.port.delta(ItemId::from("reply"), "a".repeat(400)).await.expect("text streams");
            run.port.usage(billed_output(1, 742)).await.expect("a bill above the estimate");
            run.port.call_mark(CallMark::ToolArgs(ascii(400))).await.expect("the next call streams");
            run.port.usage(billed_output(2, 1)).await.expect("a bill below it");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "reason, answer, call a tool", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(
        spinner_values(&rig, handle.id.as_str(), "liveOutputTokens"),
        [json!(600), json!(742), json!(842)],
        "400 Hangul syllables, the first bill, the second call's estimate"
    );
    assert_eq!(spinner_values(&rig, handle.id.as_str(), "outputTokens").last(), Some(&json!(743)));
}

/// The provider's count of thinking it does not show raises the figure while the model thinks, and the finished row reads
/// what the live one reached: the bill, and the live count of a last call that ended without one.
#[tokio::test(start_paused = true)]
async fn hidden_thinking_raises_the_live_count_and_the_finished_row_follows_it() {
    use super::super::run::CallMark;
    let rig = Rig::new();
    let clock = rig.clock.clone();
    rig.set_script(Arc::new(move |run| {
        let clock = clock.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let mut at = 1_000;
            for tokens in [150, 900, 3_000] {
                run.port.call_mark(CallMark::ThinkingTokens(tokens)).await.expect("shown");
                run.port.writes_landed().await.expect("taken");
                at += 1_000;
                clock.0.store(at, std::sync::atomic::Ordering::SeqCst);
            }
            run.port.delta(ItemId::from("reply"), "a".repeat(400)).await.expect("text streams");
            run.port.usage(billed_output(1, 3_752)).await.expect("the call's usage");
            run.port.writes_landed().await.expect("taken");
            clock.0.store(at + 1_000, std::sync::atomic::Ordering::SeqCst);
            run.port.call_mark(CallMark::ThinkingTokens(500)).await.expect("shown");
            run.port.writes_landed().await.expect("taken");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    rig.clock.0.store(1_000, std::sync::atomic::Ordering::SeqCst);
    turn(&handle, "think unseen", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let live = spinner_values(&rig, handle.id.as_str(), "liveOutputTokens");
    assert_eq!(live, [json!(150), json!(900), json!(3_000), json!(3_100), json!(3_752), json!(4_252)]);
    let finished = |record: mixdog_store::schema::record::Record| match record {
        mixdog_store::schema::record::Record::Item(row) => match row.body {
            mixdog_store::schema::blob::Slot::Inline(body) if body["kind"] == "turndone" => Some(body["outputTokens"].clone()),
            _ => None,
        },
        _ => None,
    };
    let rows: Vec<Value> = rig.store.records(&handle.id).into_iter().filter_map(|(_, record)| finished(record)).collect();
    assert_eq!(rows, [json!(4_252)]);
}

/// A failed attempt that is replayed is counted once: the figure holds while the replay streams what was already counted,
/// and rises again once the replay passes it.
#[tokio::test(start_paused = true)]
async fn a_retried_attempt_is_counted_once_and_the_count_never_drops() {
    use super::super::run::CallMark;
    let rig = Rig::new();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port.call_mark(CallMark::ToolArgs(ascii(400))).await.expect("the first attempt streams");
            run.port.call_mark(CallMark::AttemptDiscarded(0)).await.expect("it fails and is not kept");
            run.port.call_mark(CallMark::ToolArgs(ascii(400))).await.expect("the replay streams it again");
            run.port.call_mark(CallMark::ToolArgs(ascii(40))).await.expect("and more");
            run.port.usage(billed_output(1, 110)).await.expect("the call's usage");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "call a tool, retried", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(spinner_values(&rig, handle.id.as_str(), "liveOutputTokens"), [json!(100), json!(110)], "440 characters, the replayed 400 once");
}

/// The marks of `marks`, each at its time, then the turn ends: the thinking figures the spinner published.
async fn thinking_figures(marks: Vec<(u64, Mark)>) -> (Vec<Value>, Vec<Value>) {
    let rig = Rig::new();
    let clock = rig.clock.clone();
    rig.set_script(Arc::new(move |run| {
        let (clock, marks) = (clock.clone(), marks.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            for (at, mark) in marks {
                clock.0.store(at, std::sync::atomic::Ordering::SeqCst);
                match mark {
                    Mark::Call(mark) => run.port.call_mark(mark).await.expect("shown"),
                    Mark::Stage(stage) => run.port.stage(stage.to_owned(), Some(json!({}))).await.expect("shown"),
                }
                // The session takes the mark at its time before the clock moves on.
                run.port.writes_landed().await.expect("taken");
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    rig.clock.0.store(1_000, std::sync::atomic::Ordering::SeqCst);
    turn(&handle, "think around tools", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    (spinner_values(&rig, handle.id.as_str(), "thinkingSegmentStartedAt"), spinner_values(&rig, handle.id.as_str(), "thinkingAccumulatedMs"))
}

#[derive(Clone)]
enum Mark {
    Call(super::super::run::CallMark),
    Stage(&'static str),
}

/// Thinking after a tool batch counts from the batch's end on a route that tells no new request (an ACP agent): the tools'
/// run and the wait on the person are no thought.
#[tokio::test(start_paused = true)]
async fn thinking_after_a_tool_batch_counts_from_its_end() {
    use super::super::run::CallMark;
    let (segments, totals) = thinking_figures(vec![
        (2_000, Mark::Call(CallMark::ToolCall)),
        (3_000, Mark::Call(CallMark::ToolApproval)),
        (40_000, Mark::Call(CallMark::ToolCall)),
        (50_000, Mark::Call(CallMark::ToolPhaseCompleted)),
        (52_000, Mark::Call(CallMark::Thinking)),
        (53_000, Mark::Call(CallMark::ToolArgs(4))),
    ])
    .await;
    assert_eq!(segments, [json!(50_000)]);
    assert_eq!(totals.last(), Some(&json!(3_000)));
}

/// A failed attempt's thinking ends where it failed: the backoff before the next attempt is no thought, and that attempt's
/// thinking counts from its start.
#[tokio::test(start_paused = true)]
async fn a_retry_backoff_is_no_thinking() {
    use super::super::run::CallMark;
    let (segments, totals) = thinking_figures(vec![
        (2_000, Mark::Call(CallMark::Thinking)),
        (6_000, Mark::Stage("reconnecting")),
        (30_000, Mark::Call(CallMark::Attempt)),
        (31_000, Mark::Call(CallMark::Thinking)),
        (33_000, Mark::Call(CallMark::ToolArgs(4))),
    ])
    .await;
    assert_eq!(segments, [json!(1_000), json!(30_000)]);
    assert_eq!(totals.last(), Some(&json!(5_000 + 3_000)));
}

/// A compaction's summary call the turn makes counts in the turn's speed when it is billed, as the settled average counts
/// it: the figure moves then, not at the turn's next call.
#[tokio::test(start_paused = true)]
async fn a_summary_call_counts_in_the_turns_speed_when_it_is_billed() {
    let rig = Rig::new();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let report = crate::session::UsageReport {
                iteration: 1,
                usage: mixdog_core_api::domain::provider::Usage { input_tokens: 10, output_tokens: 900, ..Default::default() },
                model: "m".into(),
                requested_model: "m".into(),
                delta_tool_calls: 0,
                request_ms: 9000,
                delta_prompt: 10,
                send_tools: Default::default(),
                reasoning_tokens: None,
                reasoning_tokens_complete: false,
                outgoing: Vec::new().into(),
                sent_at_ms: 0,
                input_excludes_cache: false,
                tail_book: None,
            };
            run.port.usage(report).await.expect("the call's usage");
            let summary = crate::session::CompactUsageReport {
                iteration: 1,
                usage: mixdog_core_api::domain::provider::Usage { input_tokens: 50, output_tokens: 300, ..Default::default() },
                reasoning_tokens: None,
                reasoning_tokens_complete: false,
                input_excludes_cache: false,
                request_ms: 1000,
            };
            run.port.compact_usage(summary).await.expect("the summary's usage");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "call, then compact", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(turn_speeds(&rig, handle.id.as_str()), [json!({ "outputTokens": 900.0, "ms": 9000.0 }), json!({ "outputTokens": 1200.0, "ms": 10_000.0 })]);
}

/// The streaming call's live output estimate (`spinner.liveCall`) a tool call withdraws comes back with what the model streams
/// once the calls are over, whether or not a usage report came in between: a run whose model reports its usage once, at the
/// turn's end (an agent outside the loop), shows it after its first call as a provider's run does.
#[tokio::test(start_paused = true)]
async fn the_live_call_comes_back_after_the_calls_without_a_usage_report_between() {
    use super::super::run::CallMark;
    let rig = Rig::new();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            for (id, mark) in [("a1", CallMark::ToolCall), ("a2", CallMark::ToolPhaseCompleted)] {
                let item = ThreadItem::AgentMessage {
                    id: ItemId::from(id.to_owned()),
                    text: mixdog_protocol::MaybeBlob::Inline(String::new()),
                    imported_tool_runs: Vec::new(),
                    meta: Default::default(),
                };
                if id == "a2" {
                    run.port.call_mark(mark).await.expect("shown");
                }
                run.port.item_started(item).await.expect("a reply begins");
                run.port.delta(ItemId::from(id.to_owned()), format!("streamed by {id}")).await.expect("its text");
                if id == "a1" {
                    run.port.call_mark(mark).await.expect("shown");
                }
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "stream, call, stream", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let mut seen: Vec<(String, bool)> = Vec::new();
    for (_, method, params) in rig.feeds.frames(handle.id.as_str()) {
        let spinner = &params["value"]["spinner"];
        if method != "thread/runtime/updated" || !spinner.is_object() {
            continue;
        }
        let state = (spinner["mode"].as_str().unwrap_or_default().to_owned(), spinner["liveCall"].is_object());
        if seen.last() != Some(&state) {
            seen.push(state);
        }
    }
    let after_calls = seen.iter().position(|(mode, _)| mode == "tool-use").expect("the calls were shown");
    assert!(seen[..after_calls].iter().any(|(_, live)| *live), "the first reply's live output is shown: {seen:?}");
    assert!(seen[after_calls..].iter().any(|(mode, live)| mode == "requesting" && *live), "the live output comes back after the calls: {seen:?}");
}
