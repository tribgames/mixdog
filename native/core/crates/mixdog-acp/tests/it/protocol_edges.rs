//! Protocol edge cases of the agent's messages and their regressions.

use super::*;

/// One prompt turn of `session`, reported to `surface`.
async fn run_on(world: &World, session: &Arc<mixdog_acp::session::AgentSession>, surface: &Surface, text: &str) -> TurnEnd {
    let ask = Ask::Prompt(vec![json!({ "type": "text", "text": text })]);
    within("the turn", mixdog_acp::turn::run(session, Arc::new(surface.clone()), ask, world.context(CancellationToken::new()))).await
}

/// A shared server whose start never gets its `initialize` answered is stopped by the app's stop: the stop does not wait on
/// the answer, the server is closed as the end of its input closes it, and the open that waited for it ends at once.
#[tokio::test]
async fn the_apps_stop_ends_a_servers_start_whose_initialize_is_never_answered() {
    let world = World::official(&[("FAKE_AGENT_SILENT_INIT", "1")]);
    let thread = thread();
    let opening = world.agents.session(&thread, &world.preset, world.cwd(), None, None);
    let stop = async {
        world.logs("initialize").await;
        world.agents.shutdown().await;
    };
    let (opened, ()) = within("the open and the stop", async { tokio::join!(opening, stop) }).await;
    assert!(matches!(opened, Err(Refusal::Closed)));
    assert!(world.processes.list().iter().all(|process| process.exit == Some(CLOSED)), "{:?}", world.log());
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// A close the agent never answers is cancelled on shutdown (and skipped on a retiring shared server) without a fixed
/// timer: the question returns its answer and its process ends, and a retiring shared server closes via stdin EOF.
#[tokio::test]
async fn a_close_the_agent_never_answers_does_not_hold_up_the_question() {
    let world = World::new(&[("FAKE_AGENT_SILENT_CLOSE", "1")]);
    world.checked().await;
    let before = world.logged("session/close");
    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 0_i64);
    let asking = mixdog_acp::runs::ask_once(&world.agents, &world.preset, "default", "SUMMARIZE", "whoami", now);
    let stop = async {
        while world.logged("session/close") <= before {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        world.agents.shutdown().await;
    };
    let (answered, ()) = within("the answer and shutdown", async { tokio::join!(asking, stop) }).await;
    assert!(matches!(&answered, Ok(answered) if answered.text.starts_with("session=sess-1")), "{answered:?}");
    assert!(world.logged("session/close") > before, "the question's session was asked to close: {:?}", world.log());

    // On a shared server that advertises close, a non-retiring detach sends session/close without a timer, while a
    // retiring detach skips session/close and cancels any in-flight close as stdin closes.
    let shared = World::build(&[("FAKE_AGENT_SILENT_CLOSE", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    shared.checked().await;
    let before = shared.logged("session/close");
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    assert!(shared.answer_in(&a, &shared.cwd(), "whoami").await.starts_with("session=sess-1"));
    assert!(shared.answer_in(&b, &shared.folder("b"), "whoami").await.starts_with("session=sess-2"));
    let server = shared.agents.running(&a).expect("a's agent").connection.clone();
    shared.agents.release(&a);
    within("non-retiring session/close", async {
        while shared.logged("session/close") <= before {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let after_a = shared.logged("session/close");
    shared.agents.release(&b);
    within("the retiring shared server's exit", server.exited().cancelled()).await;
    assert_eq!(shared.logged("session/close"), after_a, "retiring shared server skips session/close: {:?}", shared.log());
}

/// A cancel told while no prompt was open (a stop that came as the agent answered the prompt) is written ahead of the next
/// prompt: the agent never reads it as the cancel of that one.
#[tokio::test]
async fn a_cancel_told_before_the_next_prompt_reaches_the_agent_ahead_of_it() {
    let world = World::new(&[]);
    within("the first turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    let session = world.agents.running(&thread()).expect("the session's agent");
    session.cancel(None);
    let end = run_on(&world, &session, &Surface::default(), "whoami").await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    let log = world.log();
    let cancel = log.iter().position(|line| line == "session/cancel").expect("the cancel");
    let prompt = log.iter().rposition(|line| line == "session/prompt").expect("the prompt");
    assert!(cancel < prompt, "{log:?}");
}

/// Cancelling a turn that is waiting on a cancelled prompt the agent never closed ends the wedged process so the next
/// turn opens cleanly without a fixed timer.
#[tokio::test]
async fn a_cancelled_prompt_the_agent_never_closes_does_not_hold_the_next_turn() {
    let world = World::new(&[("FAKE_AGENT_DEAF", "1")]);
    let (thread, surface, cancel) = (thread(), Surface::default(), CancellationToken::new());
    let muted = world.prompt(&thread, &surface, "mute", None, cancel.clone());
    let stop = async {
        world.logs("session/prompt").await;
        cancel.cancel();
    };
    let (end, ()) = within("the stop", async { tokio::join!(muted, stop) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let held = world.agents.running(&thread).expect("the session's agent");
    assert!(held.holds_cancelled_prompt());

    let (cancel_next, next_surface) = (CancellationToken::new(), Surface::default());
    let waiting = world.serve(&next_surface, json!({ "role": "user", "content": "whoami" }), Some("sess-1"), "default", cancel_next.clone());
    let stop_next = async { cancel_next.cancel() };
    let (end, ()) = within("cancelling the waiting turn", async { tokio::join!(waiting, stop_next) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    within("the end of the agent that held the prompt", held.connection.exited().cancelled()).await;

    let end = within(
        "the recovered turn",
        world.serve(&Surface::default(), json!({ "role": "user", "content": "whoami" }), Some("sess-1"), "default", CancellationToken::new()),
    )
    .await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=true"), "{end:?}");
}

/// On a shared server with `Reopen::Resume`, a wedged/unclosed session is never resumed concurrently with its unclosed
/// prompt or farewell `session/cancel`: an otherwise empty server retires so the next turn starts a fresh server, and
/// a server still serving another session starts a fresh session instead of resuming the wedged id.
#[tokio::test]
async fn a_wedged_prompt_on_a_shared_server_is_never_resumed_while_its_cancel_or_prompt_is_open() {
    // Alone on the shared server: cancelling the waiting turn retires the wedged server instead of keeping it leased.
    let solo = World::official(&[("FAKE_AGENT_DEAF", "1")]);
    let (cancel1, surface1) = (CancellationToken::new(), Surface::default());
    let muted = solo.serve(&surface1, json!({ "role": "user", "content": "mute" }), None, "default", cancel1.clone());
    let stop1 = async {
        solo.logs("session/prompt").await;
        cancel1.cancel();
    };
    let (end, ()) = within("first stop", async { tokio::join!(muted, stop1) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let wedged = solo.agents.running(&thread()).expect("the session's agent");
    assert!(wedged.holds_cancelled_prompt());
    let server1 = wedged.connection.clone();

    let (cancel2, surface2) = (CancellationToken::new(), Surface::default());
    let waiting = solo.serve(&surface2, json!({ "role": "user", "content": "whoami" }), Some("sess-1"), "default", cancel2.clone());
    let stop2 = async { cancel2.cancel() };
    let (end, ()) = within("second stop", async { tokio::join!(waiting, stop2) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    within("retiring the wedged shared server", server1.exited().cancelled()).await;
    assert!(solo.agents.running(&thread()).is_none());

    let end = within(
        "recovered turn on fresh server",
        solo.serve(&Surface::default(), json!({ "role": "user", "content": "whoami" }), Some("sess-1"), "default", CancellationToken::new()),
    )
    .await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=true"), "{end:?}");
    let fresh = solo.agents.running(&thread()).expect("the recovered session");
    assert_ne!(fresh.connection.handle(), server1.handle());
    assert_eq!(solo.logged("start acp"), 2, "{:?}", solo.log());

    // Alongside another active session on a close-capable shared server: the server keeps serving the keeper, while the wedged id is never resumed on it.
    let shared = World::build(&[("FAKE_AGENT_DEAF", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let keeper = ThreadId::from("sess_keeper");
    assert!(shared.answer_in(&keeper, &shared.folder("keeper"), "whoami").await.starts_with("session=sess-1"));
    let server = shared.agents.running(&keeper).expect("keeper's agent").connection.clone();

    let (cancel1, surface1) = (CancellationToken::new(), Surface::default());
    let muted = shared.serve(&surface1, json!({ "role": "user", "content": "mute" }), None, "default", cancel1.clone());
    let stop1 = async {
        while shared.logged("session/prompt") < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        cancel1.cancel();
    };
    let (end, ()) = within("shared first stop", async { tokio::join!(muted, stop1) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(shared.agents.running(&thread()).expect("wedged session").holds_cancelled_prompt());

    let (cancel2, surface2) = (CancellationToken::new(), Surface::default());
    let waiting = shared.serve(&surface2, json!({ "role": "user", "content": "whoami" }), Some("sess-2"), "default", cancel2.clone());
    let stop2 = async { cancel2.cancel() };
    let (end, ()) = within("shared second stop", async { tokio::join!(waiting, stop2) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(!server.exited().is_cancelled(), "the shared server stays up for the keeper");

    let end = within(
        "fresh session on shared server",
        shared.serve(&Surface::default(), json!({ "role": "user", "content": "whoami" }), Some("sess-2"), "default", CancellationToken::new()),
    )
    .await;
    assert!(completed_text(&end).starts_with("session=sess-3 resumed=false"), "{end:?}");
    assert_eq!(shared.logged("session/resume sess-2"), 0, "wedged sessionId must never be resumed on the same server: {:?}", shared.log());
    assert_eq!(shared.agents.running(&thread()).expect("fresh session").connection.handle(), server.handle());
    assert!(shared.answer_in(&keeper, &shared.folder("keeper"), "whoami").await.starts_with("session=sess-1"));

    // Direct detach of a wedged session inside Agents::session (cwd change) also starts a fresh session cleanly.
    let (cancel3, surface3) = (CancellationToken::new(), Surface::default());
    let muted = shared.serve(&surface3, json!({ "role": "user", "content": "mute" }), Some("sess-3"), "default", cancel3.clone());
    let stop3 = async {
        while shared.logged("session/prompt") < 5 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        cancel3.cancel();
    };
    let (end, ()) = within("shared third stop", async { tokio::join!(muted, stop3) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let moved = shared.folder("moved");
    let reopened = within("reopening after cwd change", shared.agents.session(&thread(), &shared.preset, moved, Some(held("sess-3")), Some("RULES".into())))
        .await
        .expect("fresh session opened");
    assert_eq!(reopened.session_id, "sess-4");
    assert!(reopened.restarted);
    assert_eq!(shared.logged("session/resume sess-3"), 0, "{:?}", shared.log());
}

/// What a load that failed replayed of the stored session is none of the session opened in its place.
#[tokio::test]
async fn what_a_failed_load_replayed_is_none_of_the_session_opened_in_its_place() {
    let world = World::build(&[("FAKE_AGENT_LOAD_FAILS", "1")], |preset, _| preset.quirks.reopen = mixdog_acp::preset::Reopen::Load);
    within("the first turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    world.agents.release(&thread());
    let surface = Surface::default();
    let end = within("the reopened turn", world.prompt(&thread(), &surface, "whoami", Some("sess-1"), CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=false loaded=false"), "{end:?}");
    assert_eq!(world.logged("session/load"), 1);
    let replayed = |text: &str| text.contains("replayed");
    let rows = surface.rows();
    assert!(!replayed(&surface.streamed()) && !rows.iter().any(|row| row["content"].as_str().is_some_and(replayed)), "{rows:?}");
}

/// A reopen the agent refuses for a sign-in that no longer holds signs the agent out: no new session is opened in place
/// of the stored one.
#[tokio::test]
async fn a_reopen_refused_for_the_sign_in_signs_the_agent_out_and_opens_no_new_session() {
    let world = World::new(&[("FAKE_AGENT_RESUME_AUTH", "1")]);
    within("the first turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    world.agents.release(&thread());
    let opened = within("the reopen", world.agents.session(&thread(), &world.preset, world.cwd(), Some(held("sess-1")), Some("RULES".into()))).await;
    let refused = opened.err();
    assert!(refused.as_ref().is_some_and(Refusal::signed_out), "{refused:?}");
    assert_eq!(world.agents.status()["agents"][0]["state"], "signedOut");
}

/// A call an earlier turn left running that ends while a cancelled prompt is still open is shown by the next turn.
#[tokio::test]
async fn a_background_call_that_ends_while_a_cancelled_prompt_is_open_is_shown_by_the_next_turn() {
    let world = World::new(&[]);
    let first = Surface::default();
    within("the first turn", world.prompt(&thread(), &first, "keep", None, CancellationToken::new())).await;
    let made = first.rows()[0]["toolCalls"][0]["id"].clone();
    let (thread, surface, cancel) = (thread(), Surface::default(), CancellationToken::new());
    let muted = world.prompt(&thread, &surface, "mute", None, cancel.clone());
    let stop = async {
        while world.logged("session/prompt") < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        cancel.cancel();
    };
    let (end, ()) = within("the stop", async { tokio::join!(muted, stop) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let next = Surface::default();
    let end = within("the next turn", world.prompt(&thread, &next, "whoami", None, CancellationToken::new())).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    let rows = next.rows();
    assert!(rows.iter().any(|row| row["toolCalls"][0]["arguments"]["resultOf"] == made), "{rows:?}");
}

/// A report of its context the agent makes after its prompt was answered is told by the next turn, and its window is kept.
#[tokio::test]
async fn a_report_the_agent_makes_after_its_prompt_is_answered_is_told_by_the_next_turn() {
    let world = World::new(&[]);
    let input = |text: &str| json!({ "role": "user", "content": text });
    within("the turn", world.serve(&Surface::default(), input("latereport"), None, "default", CancellationToken::new())).await;
    let session = world.agents.running(&thread()).expect("the session's agent");
    within("the late report", async {
        while session.context_use().is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let next = Surface::default();
    within("the next turn", world.serve(&next, input("whoami"), Some("sess-1"), "default", CancellationToken::new())).await;
    let windows: Vec<Value> = next
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Header(change) => change.set.get("rawContextWindow").cloned(),
            _ => None,
        })
        .collect();
    assert_eq!(windows, [json!(2000)], "{:?}", next.events());
    assert_eq!(world.agents.reported_window(&world.preset, "default"), Some(2000));
}

/// A read the agent of a session's own process makes in the name of another session is refused.
#[tokio::test]
async fn a_read_that_names_another_session_than_the_processs_own_is_refused() {
    let world = World::new(&[]);
    let note = world.dir.path().join("note.txt");
    let end =
        within("the turn", world.prompt(&thread(), &Surface::default(), &format!("readas sess-9 {}", note.display()), None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "error:the read names no session this client holds open");
}

/// Items 3 & 10: `usage_update.cost` and `cachedWriteTokens` are preserved, a subsequent turn with no `usage_update`
/// does not re-report the previous turn's context, and agent-side cancel preserves its usage.
#[tokio::test]
async fn usage_cost_cached_write_no_stale_context_and_agent_cancel_usage() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end1 = world.ask(&surface, "costusage", Turns::default()).await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    let usages1: Vec<TurnUsage> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Usage(u) => Some(u),
            _ => None,
        })
        .collect();
    assert_eq!(usages1.len(), 1);
    assert_eq!(usages1[0].cached_write_tokens, 300);
    assert_eq!(usages1[0].cost, mixdog_core_api::domain::provider::UsdTicks::from_usd(0.042));
    assert_eq!(usages1[0].context.map(|c| (c.used, c.size)), Some((500, 10000)));
    assert!(mixdog_acp::surface::input_excludes_cache(&usages1[0]));

    // Second turn on the same session sends no usage_update -> context must be None (not stale 500/10000).
    let surface2 = Surface::default();
    let end2 = within("plain turn", world.prompt(&thread(), &surface2, "plainusage", None, CancellationToken::new())).await;
    assert!(matches!(end2, TurnEnd::Completed { .. }), "{end2:?}");
    let usages2: Vec<TurnUsage> = surface2
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Usage(u) => Some(u),
            _ => None,
        })
        .collect();
    assert_eq!(usages2.len(), 1);
    assert_eq!(usages2[0].context, None, "must not re-report previous turn's context");

    // Third turn cancelled by agent carries usage -> preserved on Interrupted turn.
    let surface3 = Surface::default();
    let end3 = within("agent cancel", world.prompt(&thread(), &surface3, "agentcancel", None, CancellationToken::new())).await;
    assert_eq!(end3, TurnEnd::Interrupted);
    let usages3: Vec<TurnUsage> = surface3
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Usage(u) => Some(u),
            _ => None,
        })
        .collect();
    assert_eq!(usages3.len(), 1);
    assert_eq!((usages3[0].input_tokens, usages3[0].output_tokens), (33, 7));
}

/// Item 4: Concurrent Mixdog MCP calls do not stall the turn loop or sibling MCP calls while another holds its lane.
#[tokio::test]
async fn concurrent_mixdog_mcp_calls_run_without_stalling_turn_loop_or_siblings() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    let calling = tools.prompt(&world, &surface, "concurrent slow read");
    let drive = async {
        // Wait until the sibling `read` completed and streamed its text WHILE `slow` is still blocked!
        surface.until(|events| events.iter().any(|e| matches!(e, Event::Delta(t) if t.contains("second=read ran")))).await;
        tools.release.add_permits(1);
    };
    let (end, ()) = within("concurrent mcp calls", async { tokio::join!(calling, drive) }).await;
    let text = completed_text(&end);
    assert!(text.contains("second=read ran") && text.contains("first=slow ended"), "{text}");
}

/// Item 5: Cancelling during `session/request_permission` drops the pending approval future, answers `cancelled`, and
/// prevents queued permission requests from running after cancel.
#[tokio::test]
async fn cancelling_during_permission_drops_ask_answers_cancelled_and_skips_queued() {
    let world = World::new(&[]);
    let surface = Surface::default();
    surface.0.holds_asks.store(true, Ordering::SeqCst);
    let cancel = CancellationToken::new();
    let t = thread();
    let asking = world.prompt(&t, &surface, "twoasks", None, cancel.clone());
    let stop = async {
        surface.until(|_| !surface.0.asks.lock().unwrap().is_empty()).await;
        cancel.cancel();
    };
    let (end, ()) = within("cancelled permission", async { tokio::join!(asking, stop) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert_eq!(surface.0.asks.lock().unwrap().len(), 1, "queued second permission must never open an approval card");
    assert_eq!(surface.0.dropped_asks.load(Ordering::SeqCst), 1, "pending approval future must be dropped on cancel");
    world.logs("permission answered sess-1 cancelled").await;
}

/// Item 8: `refusal`, `max_tokens`, and `max_turn_requests` surface why the turn stopped and do not leave open tool
/// calls labelled as still running on user turns or `ask_once`.
#[tokio::test]
async fn cut_short_stop_reasons_surface_why_and_close_open_calls() {
    let world = World::new(&[]);
    for (reason, expected_why) in [("refusal", "refused"), ("max_tokens", "output tokens"), ("max_turn_requests", "model requests")] {
        let surface = Surface::default();
        let end = world.ask(&surface, &format!("stopreason {reason}"), Turns::default()).await;
        assert!(matches!(&end, TurnEnd::Completed { stop_reason: Some(r), .. } if r == reason), "{end:?}");
        assert!(surface.notices().iter().any(|n| n.contains(expected_why)), "{reason}: {:?}", surface.notices());
        let rows = surface.rows();
        let tool_row = rows.iter().find(|r| r["role"] == "tool").expect("closed tool row");
        let content = tool_row["content"].as_str().unwrap_or_default();
        assert!(!content.contains("Still running"), "{reason}: {content}");
        assert!(content.contains(expected_why), "{reason}: {content}");

        let asked = within(
            "ask_once cut short",
            mixdog_acp::runs::ask_once(&world.agents, &world.preset, "default", "RULES", &format!("stopreason {reason}"), Arc::new(|| 0_i64)),
        )
        .await;
        let err = asked.expect_err("ask_once must fail on cut-short stop reason");
        assert!(err.contains(expected_why), "{reason}: {err}");
    }
}

/// Item 9: `Judged::Refused` and `ApprovalResolution::Unavailable` fall back to `reject_always` when `reject_once` is
/// absent.
#[tokio::test]
async fn refused_and_unavailable_approvals_fall_back_to_reject_always() {
    let (world, tools) = handing(&[]);
    // ApprovalResolution::Unavailable (Surface has no queued answers -> Unavailable).
    let end_unavail = tools.prompt(&world, &Surface::default(), "rejectonly").await;
    assert_eq!(completed_text(&end_unavail), "option:deny_always");

    // Judged::Refused (Witness denies file paths containing "secret").
    let end_refused = tools.prompt(&world, &Surface::default(), "rejectonly /w/secret.txt").await;
    assert_eq!(completed_text(&end_refused), "option:deny_always");
}

/// Item 12: A `tool_call_update` arriving after call close reaches the transcript.
#[tokio::test]
async fn late_tool_call_update_after_close_reaches_transcript() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "lateupdate", Turns::default()).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    let rows = surface.rows();
    assert!(rows.iter().any(|r| r["role"] == "tool" && r["content"] == "initial"), "{rows:?}");
    assert!(rows.iter().any(|r| r["role"] == "tool" && r["content"] == "updated final"), "{rows:?}");
}

/// `Reply::close` propagates terminal transcript write failures on normal AND cut-short (`max_tokens`,
/// `max_turn_requests`, `refusal`) completions instead of reporting `TurnEnd::Completed` after dropping the final row.
#[tokio::test]
async fn reply_close_terminal_write_error_fails_turn_instead_of_completing() {
    for prompt in ["whoami", "stopreason max_tokens", "stopreason max_turn_requests", "stopreason refusal"] {
        let world = World::new(&[]);
        let surface = Surface::default();
        surface.0.refuses_assistant_text.store(true, Ordering::SeqCst);

        let end = world.ask(&surface, prompt, Turns::default()).await;
        assert!(
            matches!(&end, TurnEnd::Failed { message, reported: false, notice: Some(n), .. } if message.contains("could not be saved") && n.code == "acp-save-failed"),
            "terminal commit failure for `{prompt}` must fail the turn cleanly with acp-save-failed: {end:?}"
        );
    }
}

/// Reusing an in-process ACP session checks the rules digest so changed rules force a fresh `session/new` (never
/// resuming the stale stored session), apply the new rules cleanly, and emit the reopen-summary notice when
/// replacing the earlier ACP session summarizes the conversation (#527).
#[tokio::test]
async fn reused_session_with_changed_rules_digest_reopens_and_applies_new_rules() {
    let world = World::new(&[]);
    let first_surface = Surface::default();
    let end1 = within(
        "first rules turn",
        world.serve_with(
            &first_surface,
            json!({ "role": "user", "content": "whoami" }),
            None,
            Some("RULES-V1"),
            "default",
            CancellationToken::new(),
            Turns::default(),
        ),
    )
    .await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    assert!(first_surface.notices().is_empty(), "first turn emits no replacement notice: {:?}", first_surface.notices());
    let first_session = world.agents.running(&thread()).expect("running session").clone();
    let stored_v1 = Stored { session_id: first_session.session_id.clone(), prompt: first_session.prompt.clone() };

    let second_surface = Surface::default();
    let turns = Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() };
    let end2 = within(
        "changed rules turn",
        world.serve_with(
            &second_surface,
            json!({ "role": "user", "content": "whoami" }),
            Some(stored_v1),
            Some("RULES-V2"),
            "default",
            CancellationToken::new(),
            turns,
        ),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains("resumed=false"), "changed rules must open a fresh session, not resume the stale one: {text2}");
    assert!(text2.contains("append=RULES-V2"), "fresh session must apply the new rules: {text2}");
    assert!(text2.contains("## User\nearlier talk"), "fresh session must receive the handover summary: {text2}");
    assert_eq!(
        second_surface.notices(),
        ["Antigravity could not reopen its earlier session: the conversation above was summarized for the new one."],
        "replacing an earlier ACP session with a handover summary must notify the user"
    );
    assert_eq!(world.logged("session/resume"), 0, "stale session must not be resumed: {:?}", world.log());
    let second_session = world.agents.running(&thread()).expect("fresh session");
    assert_ne!(second_session.prompt, first_session.prompt);
}

#[tokio::test]
async fn cold_reopen_adding_rules_without_prior_digest_opens_fresh_session() {
    let world = World::new(&[]);
    let first_surface = Surface::default();
    let end1 = within(
        "first turn without rules",
        world.serve_with(&first_surface, json!({ "role": "user", "content": "whoami" }), None, None, "default", CancellationToken::new(), Turns::default()),
    )
    .await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    let first_session = world.agents.running(&thread()).expect("running session").clone();
    assert_eq!(first_session.prompt, None);
    let stored_without_digest = Stored { session_id: first_session.session_id.clone(), prompt: None };

    // Simulate a cold restart: no live handle remains, only the stored session ID with no recorded prompt digest.
    world.agents.release(&thread());
    assert!(world.agents.running(&thread()).is_none());

    let second_surface = Surface::default();
    let end2 = within(
        "cold reopen with newly supplied rules",
        world.serve_with(
            &second_surface,
            json!({ "role": "user", "content": "whoami" }),
            Some(stored_without_digest),
            Some("NEW-RULES"),
            "default",
            CancellationToken::new(),
            Turns::default(),
        ),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains("resumed=false"), "cold reopen adding rules must open a fresh session: {text2}");
    assert!(text2.contains("append=NEW-RULES"), "fresh session must apply the newly supplied rules: {text2}");
    assert_eq!(world.logged("session/resume"), 0, "stale session without rules must not be resumed: {:?}", world.log());
    assert_eq!(world.logged("session/load"), 0, "stale session without rules must not be loaded: {:?}", world.log());
    let second_session = world.agents.running(&thread()).expect("fresh session");
    assert_eq!(second_session.prompt, Some(mixdog_acp::session::digest("NEW-RULES")));
}

/// Neon `SharedServer` (`World::official`) initializes with `fs.readTextFile: false`, and `Agents::release_all` clears
/// remembered session grants so a reopened session does not inherit them.
#[tokio::test]
async fn neon_official_disables_fs_read_text_file_and_release_all_clears_grants() {
    let world = World::official(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns::default()).await;
    let text = completed_text(&end);
    assert!(text.contains("read=false"), "shared/official Neon server must initialize with fs.readTextFile=false: {text}");

    let session = world.agents.running(&thread()).expect("running session");
    let key = mixdog_tools::policy::GrantKey::tool("antigravity:demo").expect("grant key");
    session.grants.lock().unwrap().insert(key.clone());
    assert!(session.grants.lock().unwrap().contains(&key));
    world.agents.release_all();
    assert!(world.agents.running(&thread()).is_none(), "release_all drops running sessions");

    // Reopen a fresh session on the same thread and prove it does NOT inherit the old grant.
    let surface2 = Surface::default();
    let end2 = world.ask(&surface2, "whoami", Turns::default()).await;
    assert!(matches!(end2, TurnEnd::Completed { .. }), "{end2:?}");
    let reopened = world.agents.running(&thread()).expect("reopened session");
    assert!(!reopened.grants.lock().unwrap().contains(&key), "reopened session must not inherit grants cleared by release_all");
}

/// Core shutdown (`Agents::shutdown`) ends every still-open per-session and shared ACP process (including sessions
/// whose Mixdog runtime was already idle-unloaded), waits for them to exit, and refuses subsequent opens.
#[tokio::test]
async fn shutdown_ends_idle_per_session_and_shared_acp_processes_without_orphans() {
    for shared in [false, true] {
        let world = if shared { World::official(&[]) } else { World::new(&[]) };
        if !shared {
            world.checked().await;
        }
        let surface = Surface::default();
        let end = world.serve(&surface, json!({ "role": "user", "content": "whoami" }), None, "default", CancellationToken::new()).await;
        assert!(completed_text(&end).starts_with("session=sess-1"), "shared={shared}: {end:?}");
        assert!(world.agents.running(&thread()).is_some(), "shared={shared}: session running before shutdown");

        within("shutdown", world.agents.shutdown()).await;
        assert!(world.agents.running(&thread()).is_none(), "shared={shared}: shutdown drains running sessions");
        assert!(
            world.processes.list().iter().all(|process| process.exit.is_some()),
            "shared={shared}: shutdown waits for every ACP process to exit without orphans: {:?}",
            world.processes.list()
        );
        let late = world.agents.session(&thread(), &world.preset, world.cwd(), None, None).await;
        assert!(matches!(late, Err(Refusal::Closed)), "shared={shared}: open after shutdown is refused: {:?}", late.err());
    }
}
