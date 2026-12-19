//! A turn on an agent from its prompt to its end: streaming, cancels, watchdogs, process exits and summaries.

use super::*;

#[tokio::test]
async fn a_prompts_stream_becomes_live_items_and_committed_rows() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within("the turn", world.prompt(&thread(), &surface, "stream", None, CancellationToken::new())).await;
    assert_eq!(end, TurnEnd::Completed { text: "Done.".into(), stop_reason: Some("end_turn".into()), tool_calls: 2 });

    let events = surface.events();
    assert!(matches!(events.iter().find(|event| !matches!(event, Event::Mark(_))), Some(Event::Started(ThreadItem::Reasoning { .. }))), "{events:?}");
    assert!(events.iter().any(|event| matches!(event, Event::ReasoningDelta(text) if text == "thinking")), "{events:?}");
    assert!(events.iter().any(|event| matches!(event, Event::ReasoningDone(text) if text == "thinking")), "{events:?}");
    assert_eq!(surface.streamed(), "Hello worldDone.");
    assert_eq!(events.iter().filter(|event| matches!(event, Event::Started(ThreadItem::AgentMessage { .. }))).count(), 2);

    let rows = surface.rows();
    let roles: Vec<&str> = rows.iter().map(|row| row["role"].as_str().unwrap_or_default()).collect();
    assert_eq!(roles, ["assistant", "tool", "assistant", "tool", "assistant", "tool", "assistant"], "{rows:?}");
    // The text shown before a call is the call's assistant row, under the item it streamed as.
    assert_eq!(rows[0]["content"], "Hello world");
    // A call's id carries its turn, and its name is one every provider takes as a tool's name.
    assert_eq!(rows[0]["toolCalls"][0]["id"], "turn-1.t1");
    assert_eq!(rows[0]["toolCalls"][0]["name"], "shell");
    assert_eq!(rows[0]["toolCalls"][0]["arguments"], json!({ "command": "npm test" }));
    assert_eq!((&rows[1]["toolCallId"], &rows[1]["content"]), (&json!("turn-1.t1"), &json!("ok")));
    assert_eq!(rows[2]["toolCalls"][0]["name"], "antigravity_edit");
    let diff = rows[3]["uiDiff"].as_str().expect("the edit's diff");
    assert!(diff.contains("a.txt") && diff.contains("-one") && diff.contains("+two"), "{diff}");
    assert_eq!(rows[4]["toolCalls"][0]["name"], "todo");
    assert_eq!(
        rows[4]["toolCalls"][0]["arguments"]["items"],
        json!([{ "content": "first", "status": "completed" }, { "content": "second", "status": "in_progress" }])
    );
    assert_eq!(rows[5]["content"], "[x] first\n[>] second");
    assert_eq!(rows[6]["content"], "Done.");
    let streamed_item = events.iter().find_map(|event| match event {
        Event::Started(ThreadItem::AgentMessage { id, .. }) => Some(id.clone()),
        _ => None,
    });
    let committed_item = events.iter().find_map(|event| match event {
        Event::Commit(item) => Some(item.iid.clone()),
        _ => None,
    });
    assert_eq!(streamed_item, committed_item);

    let usage = events.iter().find_map(|event| match event {
        Event::Usage(usage) => Some(usage.clone()),
        _ => None,
    });
    let usage = usage.expect("the prompt's usage");
    assert_eq!((usage.input_tokens, usage.output_tokens, usage.cached_read_tokens, usage.tool_calls), (10, 5, 2, 2));
}

#[tokio::test]
async fn a_permission_request_is_asked_on_the_session_and_its_answer_returns_to_the_agent() {
    let world = World::new(&[]);
    let once = decided(json!({ "approved": true }));
    let rejected = decided(json!({ "approved": false }));
    let interrupted = ApprovalResolution::Interrupted { at: 0 };
    let for_session = decided(json!({ "approved": true, "remember": "session" }));
    // Whatever the user wants remembered, the agent is answered for this one call.
    // A session with nobody to ask (`None`) refuses.
    for (answer, said) in
        [(Some(once), "option:once"), (Some(rejected), "option:no"), (Some(interrupted), "cancelled"), (None, "option:no"), (Some(for_session), "option:once")]
    {
        let surface = Surface::default();
        surface.0.answers.lock().unwrap().extend(answer);
        let end = within("the turn", world.prompt(&thread(), &surface, "permission", None, CancellationToken::new())).await;
        assert_eq!(completed_text(&end), said);
        let asks = surface.0.asks.lock().unwrap().clone();
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].tool.as_deref(), Some("antigravity_execute"));
        assert_eq!(asks[0].reason.as_deref(), Some("Delete build"));
        assert_eq!(asks[0].payload["args"]["command"], "rm -rf build");
        // The card's words are the client's: the agent and whether its call has a title are data.
        assert_eq!(asks[0].payload["agent"], json!({ "id": "antigravity-cli", "label": "Antigravity" }));
        assert_eq!(asks[0].payload["untitled"], false);
        // The call has its card before the user is asked, under the id the ask names.
        let call = surface.rows()[0]["toolCalls"][0]["id"].as_str().expect("the call's id").to_owned();
        assert!(call.starts_with("turn-1.p1"), "{call}");
        assert_eq!(asks[0].call_id.as_ref().map(|id| id.as_str()), Some(call.as_str()));
        // The wait on the user reads as the loop's approval wait does: the spinner got its mark, once, before the ask.
        assert_eq!(surface.events().iter().filter(|event| matches!(event, Event::Mark(CallMark::ToolApproval))).count(), 1);
    }
    // What the user approved for the session is Mixdog's to remember, under the policy's key of the action: the tool
    // the agent named. That tool's next call is not asked about.
    let surface = Surface::default();
    let end = within("the turn", world.prompt(&thread(), &surface, "permission", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "option:once");
    assert!(surface.0.asks.lock().unwrap().is_empty());
    // Another tool of the same kind is: the approval covered `run_command`, not every command the agent runs.
    let surface = Surface::default();
    within("the turn", world.prompt(&thread(), &surface, "permission run_script", None, CancellationToken::new())).await;
    let asks = surface.0.asks.lock().unwrap().clone();
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].remember, [mixdog_protocol::ApprovalRemember::Session, mixdog_protocol::ApprovalRemember::Always]);
    // A deletion is never remembered, as the policy never remembers one: the session's approval is not offered for it,
    // and an approval of it answers that one call.
    for _ in 0..2 {
        let surface = Surface::default();
        surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true, "remember": "session" })));
        within("the turn", world.prompt(&thread(), &surface, "permission delete_file", None, CancellationToken::new())).await;
        let asks = surface.0.asks.lock().unwrap().clone();
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].remember, [mixdog_protocol::ApprovalRemember::Always]);
    }
    // The session's end forgets it.
    world.agents.release(&thread());
    let surface = Surface::default();
    within("the turn", world.prompt(&thread(), &surface, "permission", None, CancellationToken::new())).await;
    assert_eq!(surface.0.asks.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_cancel_stops_the_turn_and_closes_what_it_left_open() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.hang_until_stopped(&surface).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let rows = surface.rows();
    assert_eq!(rows[0]["content"], "working");
    assert_eq!(rows[0]["toolCalls"][0]["id"], "turn-1.h1");
    assert_eq!((&rows[1]["role"], &rows[1]["toolCallId"], &rows[1]["content"]), (&json!("tool"), &json!("turn-1.h1"), &json!("Cancelled")));
    let process = world.agents.running(&thread()).expect("the session's agent").connection.handle().clone();
    // The next prompt is taken by the same process as a new turn, once the agent has closed the cancelled one: the
    // agent read the cancel before it, in the order they were written.
    let next = Surface::default();
    let end = within("the next turn", world.prompt(&thread(), &next, "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=false"), "{end:?}");
    assert_eq!(world.agents.running(&thread()).expect("the session's agent").connection.handle(), &process);
    // Two processes ran in ACP mode: the one the check of the CLI opened a session in, and the session's own. No third
    // was started for the next turn, and the agent was told to cancel once.
    assert_eq!((world.logged("start acp"), world.logged("session/cancel")), (2, 1));
    // What the agent still sent for the cancelled prompt is in neither turn.
    assert_eq!(next.rows().len(), 1, "{:?}", next.rows());
}

/// The prompt is the turn's request, as a provider's is: once the agent holds a prompt it answers nothing to, the
/// watchdog judges the turn by the first-answer deadline counted from the prompt's send, and its stop ends the turn.
#[tokio::test]
async fn a_prompt_the_agent_answers_nothing_to_is_stopped_by_the_watchdog() {
    use mixdog_agent::agent_tool::progress::stale_report;
    use mixdog_agent::agent_tool::watchdog::{AgentKind, Overrides, is_watchdog_abort, resolve_policy};
    let world = World::new(&[]);
    let surface = Surface::default();
    let cancel = CancellationToken::new();
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(1_000));
    let (progress, mut watched) = tokio::sync::watch::channel(mixdog_core_run::run_host::progress::RunProgress::default());
    let session = world.agents.session(&thread(), &world.preset, world.cwd(), None, Some("RULES".into())).await.expect("the agent starts");
    let read_clock = clock.clone();
    let context = TurnContext { now_ms: Arc::new(move || read_clock.load(Ordering::SeqCst)), progress: Some(progress), ..world.context(cancel.clone()) };
    let running = mixdog_acp::turn::run(&session, Arc::new(surface.clone()), Ask::Prompt(vec![json!({ "type": "text", "text": "mute" })]), context);
    let policy =
        resolve_policy(AgentKind { name: None, hidden: false, stall_cap_idle_seconds: None }, Overrides::default(), &|_: &str| -> Option<String> { None });
    let watchdog = async {
        let sent = clock.load(Ordering::SeqCst);
        // The agent holds the prompt: the turn waits on its first answer.
        watched
            .wait_for(|progress| progress.snapshot(sent).is_some_and(|snapshot| snapshot.waiting_for_first_semantic && !snapshot.waiting_for_transport))
            .await
            .expect("the turn's progress");
        let verdict = |at: i64| stale_report(&watched.borrow().snapshot(at).expect("a snapshot"), at, &policy);
        assert_eq!(verdict(sent + policy.first_semantic_ms), None, "no verdict before the deadline has passed");
        let stalled = verdict(sent + policy.first_semantic_ms + 1).expect("the watchdog's verdict");
        assert!(is_watchdog_abort(&stalled), "{stalled}");
        // The watchdog's stop.
        cancel.cancel();
    };
    let (end, ()) = within("the watchdog's stop", async { tokio::join!(running, watchdog) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    world.logs("session/cancel").await;
}

#[tokio::test]
async fn the_agents_process_is_gone_once_its_session_is_released() {
    let dir_of_pid = tempfile::tempdir().expect("temp dir");
    let pid_file = dir_of_pid.path().join("child.pid");
    let world = World::new(&[("FAKE_AGENT_CHILD_PID_FILE", &pid_file.to_string_lossy())]);
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(matches!(end, TurnEnd::Completed { .. }));
    let session = world.agents.running(&thread()).expect("the session's agent");
    let handle = session.connection.handle().clone();
    assert!(world.processes.list().iter().any(|process| process.handle == handle && process.exit.is_none()));
    // The agent has a child of its own, which is part of what the session owns.
    #[allow(clippy::disallowed_methods, reason = "a test reads the fake agent's own file")]
    let child_pid: u32 = std::fs::read_to_string(&pid_file).expect("the child's pid").trim().parse().expect("a pid");
    let child = TrackedProc { pid: child_pid, lock: std::path::PathBuf::from(format!("{}.lock", pid_file.display())) };
    assert!(process_alive(&child), "the agent's child runs while its session does");

    world.agents.release(&thread());
    within("the agent's exit", session.connection.exited().cancelled()).await;
    assert!(world.agents.running(&thread()).is_none());
    assert!(world.processes.list().iter().all(|process| process.handle != handle || process.exit.is_some()));
    within("the child's end", async {
        while process_alive(&child) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_stored_session_is_resumed_in_a_new_process_and_never_loaded() {
    let world = World::new(&[]);
    let first = within("the first turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    // A new session carries Mixdog's rules where the agent advertises a place for them, and is offered file reads only:
    // neither file writes nor a terminal, so the agent edits with its own diff edits and runs its own commands.
    assert_eq!(completed_text(&first), "session=sess-1 resumed=false loaded=false append=RULES model=m1 read=true write=false terminal=false lead= images=0");
    let stored = world.agents.running(&thread()).expect("the session's agent").session_id.clone();

    // The daemon restarted: the agent's process is gone and the session holds only the agent's session id. The reopen
    // carries Mixdog's prompt as the open did.
    world.agents.release(&thread());
    let second = within("the second turn", world.prompt(&thread(), &Surface::default(), "whoami", Some(&stored), CancellationToken::new())).await;
    assert!(completed_text(&second).starts_with("session=sess-1 resumed=true loaded=false append=RULES model="), "{second:?}");
    let log = world.log();
    assert!(log.iter().any(|line| line == "session/resume"), "{log:?}");
    assert!(!log.iter().any(|line| line == "session/load"), "{log:?}");
}

#[tokio::test]
async fn a_cli_older_than_the_presets_minimum_is_reported_and_never_started_as_an_agent() {
    let world = World::new(&[("FAKE_AGENT_VERSION", "1.3.3")]);
    let refused = within("the refusal", world.agents.session(&thread(), &world.preset, world.cwd(), None, None)).await.err();
    assert_eq!(refused, Some(Refusal::NotReady(Readiness::VersionTooOld { version: "1.3.3".into() })));
    assert_eq!(world.log(), ["version"]);
    let status = world.agents.status();
    assert_eq!(status["agents"][0]["state"], "versionTooOld");
    assert_eq!(status["agents"][0]["version"], "1.3.3");
    assert_eq!(status["agents"][0]["minimumVersion"], "1.5.1");
    assert!(world.agents.picker_rows().is_empty());
    assert!(world.processes.list().iter().all(|process| process.exit.is_some()));
}

#[tokio::test]
async fn a_signed_out_cli_and_a_ready_one_are_told_apart() {
    let signed_out = World::new(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    let agent = signed_out.checked().await;
    assert_eq!(agent["state"], "signedOut");
    assert_eq!(agent["message"], "Authentication required");
    assert_eq!(agent["canSignIn"], true);
    assert!(signed_out.agents.picker_rows().is_empty());

    let ready = World::new(&[]);
    let agent = ready.checked().await;
    assert_eq!(agent["state"], "ready");
    assert_eq!(agent["models"], json!([{ "id": "m1", "name": "Model One" }, { "id": "m2", "name": "Model Two" }]));
    // The check's own session is closed in the agent, and its process is gone.
    assert_eq!(ready.logged("session/close"), 1);
    ready.all_exited().await;
    let rows = ready.agents.picker_rows();
    let listed: Vec<(&str, &str)> = rows.iter().map(|row| (row["id"].as_str().unwrap(), row["display"].as_str().unwrap())).collect();
    assert_eq!(listed, [("m1", "Antigravity · Model One"), ("m2", "Antigravity · Model Two")]);
    assert!(rows.iter().all(|row| row["provider"] == "acp-antigravity-cli" && row["runner"] == "acp"));
}

#[tokio::test]
async fn with_the_feature_off_nothing_is_reachable_and_no_process_is_started() {
    let world = World::new(&[]);
    world.enabled.store(false, Ordering::SeqCst);
    let refused = world.agents.session(&thread(), &world.preset, world.cwd(), None, None).await.err();
    assert_eq!(refused, Some(Refusal::Off));
    world.agents.recheck();
    assert!(world.agents.install().await.is_err());
    let status = world.agents.status();
    assert_eq!(status["enabled"], false);
    assert_eq!(status["agents"][0]["state"], "off");
    assert!(world.agents.picker_rows().is_empty());
    assert!(world.agents.selectable(&world.preset).is_err());
    assert!(world.log().is_empty());
    assert!(world.processes.list().is_empty());

    // Turning the feature off ends the agents it started.
    world.enabled.store(true, Ordering::SeqCst);
    within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    let session = world.agents.running(&thread()).expect("the session's agent");
    world.enabled.store(false, Ordering::SeqCst);
    world.agents.status();
    within("the agent's exit", session.connection.exited().cancelled()).await;
    assert!(world.agents.running(&thread()).is_none());
}

#[tokio::test]
async fn a_reply_the_agent_begins_after_its_turn_asks_for_a_turn_that_ends_with_the_reply() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within("the turn", world.prompt(&thread(), &surface, "background", None, CancellationToken::new())).await;
    assert_eq!(end, TurnEnd::Completed { text: "started".into(), stop_reason: Some("end_turn".into()), tool_calls: 1 });
    // The call the agent left running has a result, so the turn's rows are whole.
    assert_eq!(surface.rows()[1]["content"], "Still running in the agent's background.");

    let made = surface.rows()[0]["toolCalls"][0]["id"].clone();
    assert_eq!(made, "turn-1.b1");

    let session = world.agents.running(&thread()).expect("the session's agent");
    world.wakes(1).await;
    assert_eq!(*world.woken.0.lock().unwrap(), [thread()]);
    assert!(session.woken());

    // The wake's turn shows what has arrived and ends: it waits on nothing more of the agent.
    let reply = Surface::default();
    let wake = json!({ "role": "user", "content": WAKE_TEXT, "meta": { "source": "task-notification" } });
    let end = within("the reply's turn", world.serve(&reply, wake.clone(), Some("sess-1"), "default", CancellationToken::new())).await;
    assert_eq!(end, TurnEnd::Completed { text: "woke".into(), stop_reason: None, tool_calls: 1 });
    // The call's late result is an item of its own that names the call of the earlier turn; no id is in both turns.
    let rows = reply.rows();
    assert_eq!(rows.iter().map(|row| row["role"].as_str().unwrap_or_default()).collect::<Vec<_>>(), ["assistant", "tool", "assistant"], "{rows:?}");
    let late = &rows[0]["toolCalls"][0];
    assert_ne!(late["id"], made);
    assert_eq!((&late["name"], &late["arguments"]["resultOf"]), (&json!("antigravity_execute"), &made));
    assert_eq!((&rows[1]["toolCallId"], &rows[2]["content"]), (&late["id"], &json!("woke")));
    assert!(!session.woken());
    assert_eq!(world.logged("session/prompt"), 1, "a wake is never sent to the agent as a prompt");

    // The background call is forgotten: nothing of it is left to show, and a wake with no reply behind it shows nothing.
    let again = Surface::default();
    let end = within("the empty wake", world.serve(&again, wake, Some("sess-1"), "default", CancellationToken::new())).await;
    assert_eq!(end, TurnEnd::Completed { text: String::new(), stop_reason: None, tool_calls: 0 });
    assert!(again.rows().is_empty());
}

#[tokio::test]
async fn a_notification_that_is_not_the_agents_wake_is_sent_to_the_agent_as_a_prompt() {
    let world = World::new(&[]);
    within("the turn", world.prompt(&thread(), &Surface::default(), "background", None, CancellationToken::new())).await;
    world.wakes(1).await;
    // A reply of the agent's own is waiting for its turn when a routine's notification runs first.
    let surface = Surface::default();
    let routine = json!({ "role": "user", "content": "whoami from a routine", "meta": { "source": "task-notification" } });
    let end = within("the routine's turn", world.serve(&surface, routine, Some("sess-1"), "default", CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1"), "{end:?}");
    assert_eq!(world.logged("session/prompt"), 2);
    // The reply that waited is shown in that turn, before the prompt's answer.
    assert!(surface.rows().iter().any(|row| row["content"] == "woke"), "{:?}", surface.rows());
}

#[tokio::test]
async fn what_the_agent_sends_after_its_own_reply_was_stopped_starts_no_turn() {
    let world = World::new(&[]);
    within("the turn", world.prompt(&thread(), &Surface::default(), "selfask", None, CancellationToken::new())).await;
    world.wakes(1).await;
    // The user stops the reply's turn; the agent, answered, goes on and reports the end of a step.
    let stopped = CancellationToken::new();
    stopped.cancel();
    let reply = Surface::default();
    let wake = json!({ "role": "user", "content": WAKE_TEXT, "meta": { "source": "task-notification" } });
    let end = within("the stopped reply", world.serve(&reply, wake, Some("sess-1"), "default", stopped)).await;
    assert_eq!(end, TurnEnd::Interrupted);
    // The call the reply showed is closed.
    let rows = reply.rows();
    assert_eq!((&rows[1]["role"], &rows[1]["content"]), (&json!("tool"), &json!("Cancelled")), "{rows:?}");
    let end = within("the next turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    assert_eq!(world.woken.0.lock().unwrap().len(), 1, "the leftovers of the stopped reply asked for no turn");
}

#[tokio::test]
async fn an_agent_that_exits_in_the_middle_of_a_turn_fails_it_with_every_item_settled() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within("the turn", world.prompt(&thread(), &surface, "die", None, CancellationToken::new())).await;
    assert!(matches!(end, TurnEnd::Failed { code: None, .. }), "{end:?}");
    let rows = surface.rows();
    assert_eq!(rows[0]["content"], "going");
    assert_eq!((&rows[1]["role"], &rows[1]["toolCallId"]), (&json!("tool"), &rows[0]["toolCalls"][0]["id"]), "{rows:?}");
    assert_eq!(rows[1]["content"], "The agent's process ended before this call did.");
    // The thread has no agent any more, and its next turn starts one.
    assert!(world.agents.running(&thread()).is_none());
    let end = within("the next turn", world.prompt(&thread(), &Surface::default(), "whoami", Some("sess-1"), CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=true"), "{end:?}");
}

/// A turn that attaches to a session whose agent's process has already ended, everything it wrote routed, reads what was
/// left for it and fails at once as a turn whose agent exited: the stream it reads is not one nothing will ever close.
#[tokio::test]
async fn a_turn_that_attaches_after_its_agents_process_ended_fails_at_once() {
    let world = World::new(&[]);
    let session = world.agents.session(&thread(), &world.preset, world.cwd(), None, Some("RULES".into())).await.expect("the agent starts");
    session.connection.kill();
    within("the agent's exit", session.connection.exited().cancelled()).await;
    // The session leaves the agents once all its process wrote was routed: the turn attaches after that.
    within("the end of the agent's output", async {
        while world.agents.running(&thread()).is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let whoami = Ask::Prompt(vec![json!({ "type": "text", "text": "whoami" })]);
    let surface = Surface::default();
    let end = within("the turn", mixdog_acp::turn::run(&session, Arc::new(surface.clone()), whoami, world.context(CancellationToken::new()))).await;
    assert!(matches!(end, TurnEnd::Failed { code: None, .. }), "{end:?}");
    assert!(surface.rows().is_empty(), "{:?}", surface.rows());
}

#[tokio::test]
async fn a_line_of_the_agents_output_that_is_no_message_is_passed_over() {
    let world = World::new(&[]);
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "garbage", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "fine");
}

#[tokio::test]
async fn a_model_request_the_agent_never_answers_ends_with_the_turns_stop() {
    let world = World::new(&[("FAKE_AGENT_SILENT_MODEL", "1")]);
    let cancel = CancellationToken::new();
    let surface = Surface::default();
    let input = json!({ "role": "user", "content": "whoami" });
    let turn = world.serve(&surface, input, None, "m2", cancel.clone());
    let stop = async {
        while world.logged("session/set_model") == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        cancel.cancel();
    };
    let (end, ()) = within("the stop", async { tokio::join!(turn, stop) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert_eq!(world.logged("session/prompt"), 0);
    // A process that holds a request nobody will answer is not kept for the next turn.
    world.all_exited().await;
    assert!(world.agents.running(&thread()).is_none());
}

#[tokio::test]
async fn a_conversation_that_holds_no_agent_session_never_continues_the_one_a_process_still_has() {
    let world = World::new(&[]);
    within("the first turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    let first = world.agents.running(&thread()).expect("the session's agent");
    // A fork, a rewind and a clear take the agent's session out of the header; the thread's process still has it.
    let surface = Surface::default();
    let input = json!({ "role": "user", "content": "whoami" });
    let end = within("the turn after", world.serve(&surface, input, None, "default", CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=false loaded=false"), "{end:?}");
    within("the first process's exit", first.connection.exited().cancelled()).await;
    assert_eq!((world.logged("session/new"), world.logged("session/resume")), (3, 0), "the check's session, then one per conversation");
    // The new session is recorded with the conversation.
    let events = surface.events();
    assert!(events.iter().any(|event| matches!(event, Event::Header(change) if change.set.contains_key(mixdog_acp::runs::SESSION_KEY))), "{events:?}");
}

#[tokio::test]
async fn an_agent_session_that_starts_in_the_middle_of_a_conversation_is_sent_mixdogs_summary_of_it() {
    let world = World::new(&[]);
    // The route came to the agent with a conversation behind it: Mixdog's compaction summarized it, and the agent reads
    // the summary ahead of the user's message, in the first prompt of its session only.
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() }).await;
    let lead = completed_text(&end).split_once(" lead=").expect("the lead").1;
    assert!(lead.starts_with(mixdog_agent::compact::fresh::SUMMARY_PREFIX) && lead.contains("## User\nearlier talk"), "{end:?}");
    assert!(surface.notices().is_empty(), "the stored summary's divider is all the transcript shows: {:?}", surface.notices());
    let next = Surface::default();
    let input = json!({ "role": "user", "content": "whoami" });
    let end = within("the next turn", world.serve(&next, input, Some("sess-1"), "default", CancellationToken::new())).await;
    assert!(completed_text(&end).contains(" lead= images="), "{end:?}");
    assert!(next.notices().is_empty());

    // A session with no earlier conversation is sent nothing extra and told nothing.
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns::default()).await;
    assert!(completed_text(&end).contains(" lead= images="), "{end:?}");
    assert!(surface.notices().is_empty());
}

#[tokio::test]
async fn a_summary_that_cannot_be_made_fails_the_turn_and_the_agent_is_not_started_blind() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns { summary: Some(Err("the summary route answered nothing")), ..Turns::default() }).await;
    assert!(
        matches!(
            &end,
            TurnEnd::Failed { message, code: None, reported: false, notice: Some(n) }
                if message == "The conversation could not be summarized for Antigravity: the summary route answered nothing"
                    && n.code == "acp-summary-failed"
                    && n.detail.as_deref() == Some("the summary route answered nothing")
        ),
        "{end:?}"
    );
    assert_eq!(world.logged("session/prompt"), 0);
    // No agent session is recorded, so the next turn makes the summary again.
    assert!(!surface.events().iter().any(|event| matches!(event, Event::Header(_))), "{:?}", surface.events());
    assert!(world.agents.running(&thread()).is_none());
}

#[tokio::test]
async fn an_agent_whose_system_prompt_takes_nothing_reads_mixdogs_prompt_in_its_first_prompt() {
    let world = World::new(&[("FAKE_AGENT_NO_APPEND", "1")]);
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns::default()).await;
    assert!(completed_text(&end).contains(" append= model=") && completed_text(&end).contains(" lead=RULES images="), "{end:?}");
    // The session's record tells which prompt its agent holds: the same one is not sent again, a changed one is.
    let record = surface.events().into_iter().find_map(|event| match event {
        Event::Header(change) => change.set.get(mixdog_acp::runs::SESSION_KEY).cloned(),
        _ => None,
    });
    let record = record.expect("the agent's session is recorded");
    let stored = || Some(Stored { session_id: "sess-1".into(), prompt: record["prompt"].as_str().map(str::to_owned) });
    let input = || json!({ "role": "user", "content": "whoami" });
    let same =
        within("the next turn", world.serve_with(&Surface::default(), input(), stored(), Some("RULES"), "default", CancellationToken::new(), Turns::default()))
            .await;
    assert!(completed_text(&same).contains(" lead= images="), "{same:?}");
    world.agents.release(&thread());
    let changed = within(
        "the changed prompt",
        world.serve_with(&Surface::default(), input(), stored(), Some("NEW RULES"), "default", CancellationToken::new(), Turns::default()),
    )
    .await;
    assert!(completed_text(&changed).contains(" lead=NEW RULES images="), "{changed:?}");
}

#[tokio::test]
async fn a_prompts_images_are_sent_as_image_blocks_or_the_user_is_told_they_were_not() {
    let input = || {
        json!({ "role": "user", "content": [
            { "type": "image", "mimeType": "image/png", "data": "aW5saW5l" },
            { "type": "image", "mimeType": "image/png", "attachmentRef": "stored" },
            { "type": "text", "text": "whoami" },
        ] })
    };
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within("the turn", world.serve(&surface, input(), None, "default", CancellationToken::new())).await;
    assert!(completed_text(&end).ends_with(" images=2"), "{end:?}");
    assert!(surface.notices().is_empty());

    let world = World::new(&[("FAKE_AGENT_NO_IMAGES", "1")]);
    let surface = Surface::default();
    let end = within("the turn", world.serve(&surface, input(), None, "default", CancellationToken::new())).await;
    assert!(completed_text(&end).ends_with(" images=0"), "{end:?}");
    assert_eq!(surface.notices(), ["2 image(s) of this message were not sent to Antigravity: Antigravity takes no images."]);
}

#[tokio::test]
async fn a_reply_that_refuses_the_account_fails_the_turn_in_the_agents_words_and_the_agent_leaves_ready() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let surface = Surface::default();
    let end = world.ask(&surface, "suspended", Turns::default()).await;
    let said = "This service has been disabled in this account for violation of Terms of Service.";
    assert_eq!(end, TurnEnd::Refused { message: said.into() });
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["message"]), (&json!("failed"), &json!(said)), "{agent}");
    assert!(world.agents.picker_rows().is_empty());
    // A check opens a session and sends no prompt: it does not find the account served again, and the refusal stands
    // through it, in the agent's words.
    let refused = |agent: Value| assert_eq!((&agent["state"], &agent["message"]), (&json!("failed"), &json!(said)), "{agent}");
    refused(world.checked().await);
    // It stands through a restart of the app.
    let mut world = world;
    world.restart();
    refused(world.checked().await);
    assert!(world.agents.picker_rows().is_empty());
    // A turn the agent answers ends it: a session already on the agent can still ask.
    let end = world.ask(&Surface::default(), "whoami", Turns::default()).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["message"]), (&json!("ready"), &Value::Null), "{agent}");
    world.restart();
    assert_eq!(world.checked().await["state"], "ready");
}
