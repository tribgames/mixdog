//! Mid-turn compaction and the hand-over to a fresh session.

use super::*;

/// A turn over `progress`, whose summary takes the 10 minutes it may, and what a worker's watchdog says of it: at the summary's end,
/// just after it, and once the idle window has passed since.
fn slow_summary(progress: mixdog_core_run::run_host::progress::RunProgress) -> (Turns, Arc<Mutex<Vec<Option<String>>>>) {
    use mixdog_agent::agent_tool::progress::stale_report;
    use mixdog_agent::agent_tool::watchdog::{AgentKind, Overrides, resolve_policy};
    let policy = resolve_policy(AgentKind { name: Some("worker"), ..AgentKind::default() }, Overrides::default(), &|_: &str| None);
    let (progress, watched) = tokio::sync::watch::channel(progress);
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(10_000));
    let said = Arc::new(Mutex::new(Vec::new()));
    let verdict = {
        let (clock, said) = (clock.clone(), said.clone());
        move |later: i64| {
            let at = clock.load(Ordering::SeqCst) + later;
            let snapshot = watched.borrow().snapshot(at).expect("the turn's progress");
            said.lock().unwrap().push(stale_report(&snapshot, at, &policy));
        }
    };
    let (during, after, summarizing) = (verdict.clone(), verdict, clock.clone());
    let turns = Turns {
        summary: Some(Ok("SLOW_SUMMARY")),
        progress: Some(progress),
        clock: Some(clock),
        on_summary: Some(Arc::new(move || {
            summarizing.fetch_add(600_000, Ordering::SeqCst);
            during(0);
        })),
        after_summary: Some(Arc::new(move || {
            after(0);
            after(policy.idle_stale_ms + 1);
        })),
        ..Turns::default()
    };
    (turns, said)
}

fn assert_watched_outside_the_summary_alone(said: &Mutex<Vec<Option<String>>>) {
    let said = said.lock().unwrap();
    assert!(matches!(said.as_slice(), [None, None, Some(_), ..]), "{said:?}");
}

/// A route hop from the loop leaves the failed request's progress live: the hand-over's summary is not read as that request's silence.
#[tokio::test]
async fn a_hand_over_after_a_route_hop_outlasts_the_watchdog() {
    let mut progress = mixdog_core_run::run_host::progress::RunProgress::default();
    progress.ask_start(1_000);
    progress.stage_change("requesting", 1_000);
    let (turns, said) = slow_summary(progress);
    let end = World::new(&[]).ask(&Surface::default(), "whoami", turns).await;
    assert!(completed_text(&end).contains("SLOW_SUMMARY"), "{end:?}");
    assert_watched_outside_the_summary_alone(&said);
}

/// A continuation round starts on the progress the round before it settled: the compaction before its prompt is not read as idleness.
#[tokio::test]
async fn a_continuation_rounds_compaction_outlasts_the_watchdog() {
    use mixdog_core_run::run_host::progress::StreamKind;
    let world = World::official(&[]);
    let first = Surface::default();
    let end = world.ask(&first, "whoami", Turns::default()).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    let mut progress = mixdog_core_run::run_host::progress::RunProgress::default();
    progress.ask_start(1_000);
    progress.stage_change("requesting", 1_000);
    progress.stream_delta(StreamKind::Text, 2_000);
    progress.settle("done", 3_000, false);
    let (turns, said) = slow_summary(progress);
    let turns = Turns { auto_compact: true, last_context_tokens: Some(260_000), context_window: Some(1_048_576), ..turns };
    let input = json!({ "role": "user", "content": "whoami" });
    let stored = Some(recorded(&first));
    let surface = Surface::default();
    let end = within("the round", world.serve_with(&surface, input, stored, Some("RULES"), "default", CancellationToken::new(), turns)).await;
    assert!(completed_text(&end).contains("SLOW_SUMMARY"), "{end:?}");
    assert!(surface.events().iter().any(|event| matches!(event, Event::Compact(CompactStatus::Compacted))), "compacted before the prompt");
    assert_watched_outside_the_summary_alone(&said);
}

/// When an ACP session passes the session's compaction trigger on its capped 256k window mid-turn, Mixdog cancels the old
/// session before the next tool round runs, summarizes via Mixdog compaction, opens a fresh session with Mixdog's
/// rules and summary, records the fresh session id, and completes the turn with zero agent self-compaction.
#[tokio::test]
async fn mid_turn_compaction_rolls_over_to_fresh_session_before_next_tool_round() {
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read")]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let (progress, watched) = tokio::sync::watch::channel(mixdog_core_run::run_host::progress::RunProgress::default());
    let during = Arc::new(Mutex::new(None));
    let kept = during.clone();
    let turns = Turns {
        summary: Some(Ok("MIXDOG_MID_TURN_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        progress: Some(progress),
        on_summary: Some(Arc::new(move || *kept.lock().unwrap() = watched.borrow().stage())),
        ..Turns::default()
    };

    let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
    let (text, tool_calls) = match &end {
        TurnEnd::Completed { text, tool_calls, .. } => (text.as_str(), *tool_calls),
        other => panic!("expected TurnEnd::Completed after mid-turn rollover, got {other:?}"),
    };
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "Mixdog mid-turn compaction must fire once");
    assert_eq!(during.lock().unwrap().as_deref(), Some("preparing"), "a stage the progress watchdog leaves to the summary's own limit");
    assert_eq!(tool_calls, 2, "accumulated tool_calls across old (read) + fresh (read) sessions");
    assert!(text.contains("session=sess-1"), "fresh session on retired-and-restarted server must answer continuation: {text}");
    assert!(text.contains("resumed=false"), "rollover must open a fresh session, not resume: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover on !closes server must retire old server instead of leaking its harness: {:?}", world.log());
    assert!(text.contains("append=RULES"), "fresh session must receive session-start rules: {text}");
    assert!(text.contains("MIXDOG_MID_TURN_SUMMARY"), "fresh session lead must carry Mixdog's summary: {text}");

    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec!["read".to_owned(), "read".to_owned()], "round-2 shell tool on old session must never run");

    let log = world.log();
    assert!(log.iter().any(|line| line == "round2-refused"), "old session round-2 tool call must be refused: {log:?}");
    assert!(!log.iter().any(|line| line == "self-compact"), "agent self-compaction must never occur: {log:?}");

    let events = surface.events();
    assert!(events.iter().any(|e| matches!(e, Event::Stage(s) if s == "compacting")), "compacting stage emitted: {events:?}");
    assert!(events.iter().any(|e| matches!(e, Event::Compact(CompactStatus::Compacted))), "Compacted event emitted: {events:?}");
    assert!(
        !format!("{text} {events:?}").contains("cancelled by the client"),
        "the agent's answer to Mixdog's own cancel is no part of the turn: {text} {events:?}"
    );
    let recorded_sessions: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            Event::Header(change) => change.set.get(SESSION_KEY)?.get("sessionId")?.as_str().map(str::to_owned),
            _ => None,
        })
        .collect();
    assert_eq!(recorded_sessions.len(), 2, "SESSION_KEY updated for fresh rollover session: {recorded_sessions:?}");
}

/// Regression (3): when rebuilding Mixdog's system prompt fails after a compaction/summary is stored,
/// the turn fails without opening a fresh session or sending any request under pre-compaction rules,
/// matching an ordinary session (`mixdog-agent/tests/it/run_loop.rs`).
#[tokio::test]
async fn failed_prompt_rebuild_after_summary_fails_turn_without_sending_request() {
    const SUMMARY: &str = "EARLIER_SUMMARY";
    const ERR: &str = "the prompt could not be composed";
    for case in ["before the turn", "mid-turn", "hand-over"] {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read")]));
        let surface = Surface::default();
        let end = match case {
            "before the turn" => {
                let due = Some(mixdog_acp::runs::Due { used: 900, trigger: 800 });
                let turns = Turns { summary: Some(Ok(SUMMARY)), due, rebuilt_error: Some(ERR), ..Turns::default() };
                let input = json!({ "role": "user", "content": "whoami" });
                within(case, world.serve_with(&surface, input, Some(held("sess-9")), Some("OLD_RULES"), "default", CancellationToken::new(), turns)).await
            }
            "mid-turn" => {
                let turns = Turns {
                    mid_turn_summary: Some(Ok(SUMMARY)),
                    calls: Some(tools.calls(&surface)),
                    auto_compact: true,
                    rebuilt_error: Some(ERR),
                    ..Turns::default()
                };
                world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await
            }
            _ => world.ask(&surface, "whoami", Turns { summary: Some(Ok(SUMMARY)), rebuilt_error: Some(ERR), ..Turns::default() }).await,
        };
        assert!(
            matches!(
                &end,
                TurnEnd::Failed { message, reported: false, notice: Some(n), .. }
                    if message.contains(ERR)
                        && n.code == "acp-prompt-rebuild-failed"
                        && n.detail.as_deref() == Some(ERR)
            ),
            "{case}: turn must fail with coded acp-prompt-rebuild-failed notice, got {end:?}"
        );
        match case {
            "before the turn" => {
                assert_eq!(world.logged("session/new"), 0, "{case}: no fresh session opened under pre-compaction rules: {:?}", world.log());
                assert_eq!(world.logged("session/prompt"), 0, "{case}: no request sent under pre-compaction rules: {:?}", world.log());
                assert!(
                    surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Compacted))),
                    "{case}: compaction record must still be emitted: {:?}",
                    surface.events()
                );
            }
            "mid-turn" => {
                assert_eq!(world.logged("session/new"), 1, "{case}: no fresh session opened after mid-turn compaction: {:?}", world.log());
                assert_eq!(world.logged("session/prompt"), 1, "{case}: no post-compaction request sent under pre-compaction rules: {:?}", world.log());
                assert!(
                    surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Compacted))),
                    "{case}: mid-turn compaction record must still be emitted: {:?}",
                    surface.events()
                );
            }
            _ => {
                assert_eq!(world.logged("session/prompt"), 0, "{case}: no request sent under pre-compaction rules: {:?}", world.log());
            }
        }
    }
}

/// Regression: after a failed reopen (stored session A unavailable, B opened, summary stored,
/// prompt rebuild fails, B closed), the next turn must NEVER load A or skip the stored summary,
/// even if A becomes loadable again or a stale header still names A alongside an undelivered summary.
#[tokio::test]
async fn failed_reopen_after_summary_never_reloads_old_session_or_skips_stored_summary() {
    const SUMMARY: &str = "STORED_HANDOFF_SUMMARY";
    const ERR: &str = "the prompt could not be composed";
    let world = World::official(&[("FAKE_AGENT_REJECT_LOAD", "sess-A")]);
    let surface = Surface::default();

    // Turn 1: stored header names `sess-A`, reopen fails -> B opens -> hand_over stores summary ->
    // prompt rebuild fails (`after_summary` returns Err) -> B closes and `SESSION_KEY` (`sess-A`) is unset.
    let end1 = within(
        "failed reopen + rebuild",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "turn 1" }),
            Some(held("sess-A")),
            Some("OLD_RULES"),
            "default",
            CancellationToken::new(),
            Turns { summary: Some(Ok(SUMMARY)), rebuilt_error: Some(ERR), ..Turns::default() },
        ),
    )
    .await;
    assert!(
        matches!(
            &end1,
            TurnEnd::Failed { message, reported: false, notice: Some(n), .. }
                if message.contains(ERR) && n.code == "acp-prompt-rebuild-failed" && n.detail.as_deref() == Some(ERR)
        ),
        "{end1:?}"
    );
    assert!(
        surface.headers().iter().any(|change| change.unset.iter().any(|k| k == SESSION_KEY)),
        "failed after_summary must unset stale SESSION_KEY naming sess-A: {:?}",
        surface.headers()
    );
    assert_eq!(world.logged("session/prompt"), 0, "failed rebuild must not send any prompt: {:?}", world.log());

    // Turn 2: even if a stale header still carries `sess-A` alongside an undelivered stored summary
    // (`has_undelivered_summary() == true`) on an agent that WOULD gladly load `sess-A`, `runs.rs`
    // clears `SESSION_KEY` first and opens a fresh session carrying `STORED_HANDOFF_SUMMARY`!
    let world2 = World::official(&[]);
    let surface2 = Surface::default();
    let end2 = within(
        "next turn with undelivered summary",
        world2.serve_with(
            &surface2,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-A")),
            Some("NEW_RULES"),
            "default",
            CancellationToken::new(),
            Turns { summary: Some(Ok(SUMMARY)), undelivered_summary: true, ..Turns::default() },
        ),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains(SUMMARY), "next turn must never skip stored summary: {text2}");
    assert_eq!(world2.logged("session/load"), 0, "next turn must never reload stale sess-A when summary is undelivered: {:?}", world2.log());
    assert!(
        surface2.headers().iter().any(|change| change.unset.iter().any(|k| k == SESSION_KEY)),
        "undelivered summary guard must unset stale SESSION_KEY before opening: {:?}",
        surface2.headers()
    );
}

/// A stop pressed while the hand-over closes the session it replaces, and the agent never answers the close, ends the
/// turn there: the session is not opened again, its process ends, and the conversation names no agent session.
#[tokio::test]
async fn a_stop_while_the_hand_over_closes_the_session_it_replaces_ends_the_turn_and_leaves_no_session() {
    // The agent holds the close of the session opened under the prompt the hand-over replaces, and no other.
    let world = World::new(&[("FAKE_AGENT_HOLDS_CLOSE", "RULES")]);
    let surface = Surface::default();
    let cancel = CancellationToken::new();
    let turns = Turns { summary: Some(Ok("EARLIER_SUMMARY")), rebuilt: Some("REBUILT"), ..Turns::default() };
    let input = json!({ "role": "user", "content": "whoami" });
    let running = world.serve_with(&surface, input, None, Some("RULES"), "default", cancel.clone(), turns);
    let stop = async {
        world.logs("held session/close").await;
        let handle = world.agents.running(&thread()).expect("the session being closed").connection.handle().clone();
        cancel.cancel();
        handle
    };
    let (end, handle) = within("the stop", async { tokio::join!(running, stop) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    world.exited(&handle).await;
    assert!(world.agents.running(&thread()).is_none(), "no session is left open for the thread");
    let recorded = surface.events().into_iter().any(|event| matches!(event, Event::Header(change) if change.set.contains_key(SESSION_KEY)));
    assert!(!recorded, "the conversation names no agent session: {:?}", surface.events());
}

/// A stop pressed while the hand-over reads the session's tools, to tell whether the next turn goes on in the session, ends
/// the turn there: the session is not opened again, its process ends, and the conversation names no agent session.
#[tokio::test]
async fn a_stop_while_the_hand_over_reads_the_sessions_tools_ends_the_turn_and_leaves_no_session() {
    // The agent reads the tools as its session opens, so the hand-over compares them; the reading after the summary is
    // stored never ends.
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_LISTS_AT_OPEN", "1")]));
    let surface = Surface::default();
    let cancel = CancellationToken::new();
    let holds = tools.holds_listing.clone();
    let on_summary: Arc<dyn Fn() + Send + Sync> = Arc::new(move || holds.store(true, Ordering::SeqCst));
    let turns = Turns { summary: Some(Ok("EARLIER_SUMMARY")), on_summary: Some(on_summary), ..Turns::default() };
    let input = json!({ "role": "user", "content": "whoami" });
    let running = world.serve_with(&surface, input, None, Some("RULES"), "default", cancel.clone(), turns);
    let stop = async {
        tools.listing_held.cancelled().await;
        let handle = world.agents.running(&thread()).expect("the session being compared").connection.handle().clone();
        cancel.cancel();
        handle
    };
    let (end, handle) = within("the stop", async { tokio::join!(running, stop) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    world.exited(&handle).await;
    assert!(world.agents.running(&thread()).is_none(), "no session is left open for the thread");
    let recorded = surface.events().into_iter().any(|event| matches!(event, Event::Header(change) if change.set.contains_key(SESSION_KEY)));
    assert!(!recorded, "the conversation names no agent session: {:?}", surface.events());
}

/// An agent that takes a changed prompt on a reopen (`Quirks::reopen_takes_prompt`) goes on in its session when Mixdog's
/// prompt changed, running or reopened once its process is gone: the session is reopened under the new prompt and
/// nothing is handed over. The shipped presets do not take one, and open a new session for it
/// (`reused_session_with_changed_rules_digest_reopens_and_applies_new_rules`).
#[tokio::test]
async fn an_agent_that_takes_a_changed_prompt_on_a_reopen_goes_on_in_its_session_under_it() {
    for released in [false, true] {
        let world = World::build(&[], |preset, _| preset.quirks.reopen_takes_prompt = true);
        let first = Surface::default();
        let input = json!({ "role": "user", "content": "whoami" });
        let end =
            within("the first turn", world.serve_with(&first, input.clone(), None, Some("RULES-V1"), "default", CancellationToken::new(), Turns::default()))
                .await;
        assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
        let stored = recorded(&first);
        let opened = world.logged("session/new");
        if released {
            world.agents.release(&thread());
        }

        let hand_overs = Arc::new(AtomicUsize::new(0));
        let turns = Turns { summary: Some(Ok("SUMMARY")), hand_over_calls: Some(hand_overs.clone()), ..Turns::default() };
        let next = Surface::default();
        let end = within(
            "the changed prompt's turn",
            world.serve_with(&next, input, Some(stored.clone()), Some("RULES-V2"), "default", CancellationToken::new(), turns),
        )
        .await;
        let said = completed_text(&end);
        assert!(said.starts_with(&format!("session={} resumed=true ", stored.session_id)), "released={released}: the session goes on, reopened: {said}");
        assert!(said.contains("append=RULES-V2"), "released={released}: under the new prompt: {said}");
        assert_eq!(world.logged("session/new"), opened, "released={released}: no session is opened: {:?}", world.log());
        assert_eq!(hand_overs.load(Ordering::SeqCst), 0, "released={released}: nothing is handed over");
        assert_eq!(recorded(&next).prompt, Some(mixdog_acp::session::digest("RULES-V2")), "released={released}: the conversation records the new prompt");
    }
}

/// If `usage_update` crosses the trigger while a Mixdog tool call is already in flight, Mixdog lets the in-flight tool
/// finish and commit its result row to the transcript, then refuses its MCP answer after `session/cancel` so the old
/// session cannot start another LLM round, compacts, and continues on a fresh session.
#[tokio::test]
async fn mid_turn_compaction_waits_for_in_flight_tool_to_commit_before_rolling_over() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("INFLIGHT_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    // The agent reports its context once `slow` runs; `slow` ends once the turn has read that report.
    let release = async {
        surface.until_context(260_687).await;
        tools.release.add_permits(1);
    };
    let (end, ()) = tokio::join!(world.ask(&surface, "inflightcompact 260687 1048576 slow", turns), release);

    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once after in-flight tool commits");
    assert!(text.contains("resumed=false"), "fresh session continued turn: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());
    assert!(text.contains("INFLIGHT_SUMMARY"), "fresh session received Mixdog summary: {text}");

    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec![SLOW.to_owned()], "in-flight slow tool ran to completion");
    let committed_tool = surface.events().into_iter().any(|e| match e {
        Event::Commit(item) => item.body.get("role").and_then(Value::as_str) == Some("tool"),
        _ => false,
    });
    assert!(committed_tool, "in-flight tool result row must be committed before rollover");

    let log = world.log();
    assert!(log.iter().any(|line| line == "inflight-refused"), "old session must receive refused MCP answer after cancel: {log:?}");
    assert!(!log.iter().any(|line| line == "self-compact"), "old session must not self-compact: {log:?}");
}

/// Mid-turn compaction failure emits `CompactStatus::Failed` and a visible warning notice, keeps the old session
/// running without replacing it, and finishes the turn; user cancellation during mid-turn compaction returns
/// `TurnEnd::Interrupted`, ends the old session, and settles progress to `"done"`.
#[tokio::test]
async fn mid_turn_compaction_failure_and_cancellation_stop_cleanly() {
    // 1. Compactor error during mid-turn rollover keeps the old session and continues the turn.
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let (progress1, watched1) = tokio::sync::watch::channel(mixdog_core_run::run_host::progress::RunProgress::default());
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        mid_turn_summary: Some(Err("compactor unavailable")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        progress: Some(progress1),
        ..Turns::default()
    };
    let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
    let text = completed_text(&end);
    assert!(text.contains("session=sess-1"), "turn must continue and finish on the original session: {text}");
    assert_eq!(world.logged("start acp"), 1, "failed mid-turn compaction must not replace the server tree: {:?}", world.log());
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "compaction must run once and not storm");
    assert!(
        surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Failed))),
        "CompactStatus::Failed emitted on error: {:?}",
        surface.events()
    );
    assert!(
        surface
            .coded_notices()
            .iter()
            .any(|(_, payload)| { payload.code == "acp-mid-turn-summary-failed" && payload.detail.as_deref() == Some("compactor unavailable") }),
        "visible coded warning notice emitted on compaction error: {:?}",
        surface.coded_notices()
    );
    assert_eq!(surface.0.final_commits.lock().unwrap().len(), 1, "final reply must be saved exactly once");
    assert_eq!(watched1.borrow().stage().as_deref(), Some("done"), "progress must settle to done when turn continues and completes");

    // 2. Cancellation while `compact_mid_turn` is running.
    let (world2, tools2) = handing_in(World::official(&[]));
    let surface2 = Surface::default();
    let cancel = CancellationToken::new();
    let (progress2, watched2) = tokio::sync::watch::channel(mixdog_core_run::run_host::progress::RunProgress::default());
    let turns2 = Turns {
        stops_mid_turn_summary: Some(cancel.clone()),
        calls: Some(tools2.calls(&surface2)),
        auto_compact: true,
        progress: Some(progress2),
        ..Turns::default()
    };
    let end2 = within(
        "cancelled mid-turn compaction",
        world2.serve_with(
            &surface2,
            json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }),
            None,
            Some("RULES"),
            "default",
            cancel,
            turns2,
        ),
    )
    .await;
    assert!(matches!(end2, TurnEnd::Interrupted), "expected TurnEnd::Interrupted, got {end2:?}");
    assert!(world2.agents.running(&thread()).is_none(), "old agent session must be ended when cancelled mid-compaction: {:?}", world2.log());
    assert_eq!(watched2.borrow().stage().as_deref(), Some("done"), "progress must settle to done on cancel during compaction");

    // 3. Cancellation racing with `compact_mid_turn` returning an error still ends the old session without emitting Failed.
    let (world3, tools3) = handing_in(World::official(&[]));
    let surface3 = Surface::default();
    let cancel3 = CancellationToken::new();
    *surface3.0.stops_on_stage.lock().unwrap() = Some(("requesting", cancel3.clone()));
    let (progress3, watched3) = tokio::sync::watch::channel(mixdog_core_run::run_host::progress::RunProgress::default());
    let turns3 = Turns {
        mid_turn_summary: Some(Err("the summary could not be stored: Cancelled")),
        calls: Some(tools3.calls(&surface3)),
        auto_compact: true,
        progress: Some(progress3),
        ..Turns::default()
    };
    let end3 = within(
        "cancel racing with mid-turn compaction error",
        world3.serve_with(
            &surface3,
            json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }),
            None,
            Some("RULES"),
            "default",
            cancel3,
            turns3,
        ),
    )
    .await;
    assert!(matches!(end3, TurnEnd::Interrupted), "expected TurnEnd::Interrupted, got {end3:?}");
    assert!(world3.agents.running(&thread()).is_none(), "old agent session must be ended when cancel races with compaction error: {:?}", world3.log());
    assert!(
        !surface3.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Failed))),
        "cancelled compaction must not emit CompactStatus::Failed: {:?}",
        surface3.events()
    );
    assert_eq!(watched3.borrow().stage().as_deref(), Some("done"), "progress must settle to done when cancel races with compaction error");
}

/// Deterministic rollover guard: a fresh session whose first live `usage_update` is already at or over the trigger
/// does not roll over again in that turn; whereas a fresh session that starts below the trigger and later crosses it
/// still rolls over normally.
#[tokio::test]
async fn mid_turn_compaction_no_progress_guard_prevents_infinite_rollover() {
    // 1. Fresh session's first usage_update is already >= trigger -> disabled for remainder of turn (1 rollover).
    {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_RECOMPACT", "260687 1048576")]));
        let surface = Surface::default();
        // The fresh session's `shell` call runs, and the session's gate asks the user about every `shell`.
        surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("GUARDED_SUMMARY")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };

        let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
        let text = completed_text(&end);
        assert!(text.contains("continued-after-guard"), "fresh session must finish without second rollover: {text}");
        assert_eq!(world.logged("start acp"), 2, "first rollover retired old !closes server: {:?}", world.log());
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "fresh session already over trigger must not roll over again");
        let log = world.log();
        assert!(log.iter().any(|line| line == "recompact-continued"), "fresh session's tool must run once rollover is disabled: {log:?}");
    }

    // 2. Fresh session starts below trigger (50_000), then crosses trigger (260_687) -> rolls over a second time.
    {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_RECOMPACT", "50000 260687 1048576")]));
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("SECOND_ROLLOVER_SUMMARY")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };

        let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
        let text = completed_text(&end);
        assert!(text.contains("SECOND_ROLLOVER_SUMMARY"), "fresh session starting below trigger must roll over again on later crossing: {text}");
        assert_eq!(world.logged("start acp"), 3, "each rollover retires the old !closes server: {:?}", world.log());
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 2, "must roll over twice when fresh session started below trigger");
    }
}

/// Review 1: an open agent-owned tool call prevents rollover until it completes; while waiting for that quiet point,
/// a Mixdog tool request is answered normally (never deferred/refused), and once the agent call closes with its real
/// result Mixdog sends `session/cancel`, observes the prompt response, and rolls over cleanly.
#[tokio::test]
async fn mid_turn_compaction_waits_for_open_agent_tool_call_before_rolling_over() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("OPEN_AGENT_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    let end = world.ask(&surface, "openagentcompact 260687 1048576 read", turns).await;
    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction must fire once after open agent call finishes");
    assert!(text.contains("resumed=false"), "fresh session continued turn: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());
    assert!(text.contains("OPEN_AGENT_SUMMARY"), "fresh session received Mixdog summary: {text}");

    let tool_results: Vec<String> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Commit(item) if item.body.get("role").and_then(Value::as_str) == Some("tool") => Some(item.body.to_string()),
            _ => None,
        })
        .collect();
    assert!(
        tool_results.iter().any(|row| row.contains("BUILD_OK_REAL_RESULT")),
        "open agent call must commit its real result before rollover: {tool_results:?}"
    );
    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec!["read".to_owned()], "Mixdog tool requested while agent call is open must run normally");

    let log = world.log();
    assert!(log.iter().any(|line| line == "open-agent-mixdog-ok"), "Mixdog tool must be answered while agent call is open: {log:?}");
    let done_idx = log.iter().position(|line| line == "open-agent-a1-completed").expect("a1 completed logged");
    let cancel_idx = log.iter().position(|line| line == "session/cancel").expect("session/cancel logged");
    assert!(done_idx < cancel_idx, "session/cancel ({cancel_idx}) must wait until a1 completes ({done_idx}): {log:?}");
}

/// A permission request with no earlier `tool_call`, arriving after the context crossed the trigger at a quiet point,
/// opens its call's card as in any turn: the user answers it, the call commits its real result, and only then is
/// `session/cancel` sent and the turn rolled over.
#[tokio::test]
async fn mid_turn_compaction_opens_card_for_permission_without_prior_tool_call() {
    let world = World::official(&[]);
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns { summary: Some(Ok("CANCEL_ORDER_SUMMARY")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };

    let end = world.ask(&surface, "cancelorder 260687 1048576", turns).await;
    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once");
    assert!(text.contains("resumed=false"), "fresh session continued turn: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());

    let log = world.log();
    assert!(log.iter().any(|line| line == "permission answered sess-1 selected"), "the user's approval must answer the permission: {log:?}");
    let done_idx = log.iter().position(|line| line == "pending-perm-p1-completed").unwrap_or_else(|| panic!("p1 must complete: {log:?}"));
    let cancel_idx = log.iter().position(|line| line == "session/cancel").unwrap_or_else(|| panic!("missing session/cancel in log: {log:?}"));
    assert!(done_idx < cancel_idx, "session/cancel ({cancel_idx}) must follow p1's completion ({done_idx}): {log:?}");

    let tool_rows = tool_rows(&surface);
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("P1_APPROVED_RESULT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "p1 keeps its real result: {tool_rows:?}"
    );
}

/// A rollover whose `session/cancel` the agent answers with an error leaves the agent's session behind: the header
/// stops naming it, its process ends, and the next turn opens a fresh session instead of resuming the one that holds
/// the refusal "Context compacted".
#[tokio::test]
async fn mid_turn_compaction_cancel_ending_in_agent_error_leaves_old_session_behind() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("SHOULD_NOT_COMPACT")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    let end = world.ask(&surface, "cancelerror 260687 1048576", turns).await;
    assert!(matches!(end, TurnEnd::Failed { .. }), "the agent's error fails the turn: {end:?}");
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "no rollover without the cancel's answer");
    let log = world.log();
    assert!(log.iter().any(|line| line == "cancel-error-refused"), "the Mixdog tool is refused as compacted after session/cancel: {log:?}");
    assert!(world.agents.running(&thread()).is_none(), "the left-behind session's process ended");

    let stored = surface.events().into_iter().fold(None, |stored, event| match event {
        Event::Header(change) if change.unset.iter().any(|key| key == SESSION_KEY) => None,
        Event::Header(change) => change.set.get(SESSION_KEY).and_then(|value| value["sessionId"].as_str()).map(held).or(stored),
        _ => stored,
    });
    assert_eq!(stored, None, "the header no longer names the left-behind session: {:?}", surface.events());

    let next = Surface::default();
    let end2 = within(
        "the next turn",
        world.serve_with(&next, json!({ "role": "user", "content": "whoami" }), stored, Some("RULES"), "default", CancellationToken::new(), Turns::default()),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains("resumed=false") && text2.contains("loaded=false"), "the next turn opens a fresh session: {text2}");
    assert_eq!(world.logged("session/new"), 2, "the next turn opens a new session instead of reusing the left-behind one: {:?}", world.log());
}

/// A call the agent kept running from an earlier turn counts as open: crossing the trigger while it runs answers a
/// Mixdog tool as in any turn, and `session/cancel` waits until that call ends.
#[tokio::test]
async fn mid_turn_compaction_waits_for_call_kept_running_from_earlier_turn() {
    let (world, tools) = handing_in(World::official(&[]));
    let first = Surface::default();
    let end1 = within(
        "the first turn",
        world.serve_with(&first, json!({ "role": "user", "content": "keep" }), None, Some("RULES"), "default", CancellationToken::new(), Turns::default()),
    )
    .await;
    assert!(completed_text(&end1).contains("kept"), "{end1:?}");

    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("KEPT_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };
    let end = within(
        "the rollover turn",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "keptcompact 260687 1048576" }),
            Some(held("sess-1")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns,
        ),
    )
    .await;
    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once the kept call ends");
    assert!(text.contains("resumed=false") && text.contains("KEPT_SUMMARY"), "fresh session continued turn: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());

    let log = world.log();
    assert!(log.iter().any(|line| line == "kept-mixdog-ok"), "the Mixdog tool runs while the kept call is open: {log:?}");
    let done_idx = log.iter().position(|line| line == "kept-call-completed").unwrap_or_else(|| panic!("kept call must complete: {log:?}"));
    let cancel_idx = log.iter().position(|line| line == "session/cancel").unwrap_or_else(|| panic!("missing session/cancel in log: {log:?}"));
    assert!(done_idx < cancel_idx, "session/cancel ({cancel_idx}) must wait for the kept call ({done_idx}): {log:?}");
    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec!["read".to_owned()], "the Mixdog tool ran");
}

/// Defect caught: while an agent-owned call opened in the current step is still open, launching a second Mixdog tool
/// after a first Mixdog answer must not seal the first answer into the current step (where a delayed `usage_update`
/// would discard it) and a second `usage_update` must not clear `appended`; both answers remain counted so compaction
/// triggers once the own call completes and the turn becomes quiet.
#[tokio::test]
async fn open_own_call_across_mixdog_answers_does_not_undercount_on_delayed_usage() {
    let (world, tools) = handing_in(World::official(&[]));
    tools.release.add_permits(2);
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("OPEN_OWN_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };
    let end = within("open own call across mixdog answers", world.ask(&surface, "openownundercount 240000 1048576 36000 18000", turns)).await;
    let text = completed_text(&end);
    let log = world.log();
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "must compact once own call closes with full appended counted: {log:?}");
    assert!(text.contains("resumed=false") && text.contains("OPEN_OWN_SUMMARY"), "fresh session continued turn: {text}");
    assert!(log.iter().any(|line| line == "openown-m1-ok"), "M1 ran while a1 was open: {log:?}");
    assert!(log.iter().any(|line| line == "openown-m2-ok"), "M2 ran while a1 was open: {log:?}");
    assert!(log.iter().any(|line| line == "openown-after-refused"), "follow-up tool refused on rollover: {log:?}");
    let done_idx = log.iter().position(|line| line == "openown-a1-completed").unwrap_or_else(|| panic!("a1 must complete: {log:?}"));
    let cancel_idx = log.iter().position(|line| line == "session/cancel").unwrap_or_else(|| panic!("missing session/cancel: {log:?}"));
    assert!(done_idx < cancel_idx, "session/cancel ({cancel_idx}) must wait for open own call a1 ({done_idx}): {log:?}");
}

/// The segment a rollover cancels reports its usage, as every other end of a segment does.
#[tokio::test]
async fn mid_turn_compaction_reports_cancelled_segment_usage() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let turns = Turns { summary: Some(Ok("USAGE_SUMMARY")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };

    let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
    completed_text(&end);
    let usages: Vec<TurnUsage> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Usage(u) => Some(u),
            _ => None,
        })
        .collect();
    assert_eq!(usages.len(), 2, "one usage report per segment: {usages:?}");
    assert_eq!(usages[0].context.map(|context| context.used), Some(260_687), "the cancelled segment reports its context: {usages:?}");
    assert_eq!(usages[0].tool_calls, 1, "the cancelled segment reports its tool call: {usages:?}");
}

/// On mid-turn rollover, the fresh session still receives the turn's image and file attachments (both when the agent
/// supports embedded resources and when text files are sent as inline text blocks).
#[tokio::test]
async fn mid_turn_compaction_resends_turn_image_and_file_attachments_to_fresh_session() {
    let input = || {
        json!({
            "role": "user",
            "content": [
                { "type": "image", "mimeType": "image/png", "attachmentRef": "stored" },
                { "type": "text", "attachmentRef": "note", "filename": "note.md" },
                { "type": "file", "mimeType": "application/pdf", "attachmentRef": "paper", "filename": "paper.pdf" },
                { "type": "text", "text": "midcompact 260687 1048576 read shell" },
            ]
        })
    };

    // 1. Agent with embeddedContext enabled: image block + embedded `resource` (note) + `resource_link` (paper).
    let (embedded_world, embedded_tools) = handing_in(World::official(&[("FAKE_AGENT_EMBEDDED", "1")]));
    let embedded_surface = Surface::default();
    let embedded_turns =
        Turns { summary: Some(Ok("ATTACH_EMBEDDED_SUMMARY")), calls: Some(embedded_tools.calls(&embedded_surface)), auto_compact: true, ..Turns::default() };
    let embedded_end = within(
        "embedded mid-turn rollover with attachments",
        embedded_world.serve_with(&embedded_surface, input(), None, Some("RULES"), "default", CancellationToken::new(), embedded_turns),
    )
    .await;
    assert!(matches!(embedded_end, TurnEnd::Completed { .. }), "the embedded turn did not complete: {embedded_end:?} {:?}", embedded_world.log());
    let embedded_text = completed_text(&embedded_end);
    assert!(embedded_text.contains("resumed=false"), "fresh session answered: {embedded_text}");
    assert_eq!(embedded_world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", embedded_world.log());
    assert!(embedded_text.contains("images=1"), "fresh session must receive turn image block: {embedded_text}");
    let (_, embedded_files_raw) = embedded_text.rsplit_once(" files=").expect("files suffix");
    let embedded_files: Value = serde_json::from_str(embedded_files_raw).expect("files json");
    let expected_note = json!({
        "type": "resource",
        "resource": { "uri": "file:///C:/data%20dir/blobs/note", "mimeType": "text/plain", "text": "# Notes\nplover" }
    });
    let expected_paper = json!({
        "type": "resource_link",
        "uri": "file:///C:/data%20dir/blobs/paper",
        "name": "paper.pdf",
        "mimeType": "application/pdf"
    });
    assert_eq!(embedded_files, json!([expected_note, expected_paper]), "fresh session must receive embedded + linked file blocks");

    // 2. Agent without embeddedContext: image block + `[Attached file: note.md]` text block + `resource_link` (paper).
    let (plain_world, plain_tools) = handing_in(World::official(&[]));
    let plain_surface = Surface::default();
    let plain_turns =
        Turns { summary: Some(Ok("ATTACH_PLAIN_SUMMARY")), calls: Some(plain_tools.calls(&plain_surface)), auto_compact: true, ..Turns::default() };
    let plain_end = within(
        "plain mid-turn rollover with attachments",
        plain_world.serve_with(&plain_surface, input(), None, Some("RULES"), "default", CancellationToken::new(), plain_turns),
    )
    .await;
    let plain_text = completed_text(&plain_end);
    assert!(plain_text.contains("resumed=false"), "fresh session answered: {plain_text}");
    assert_eq!(plain_world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", plain_world.log());
    assert!(plain_text.contains("images=1"), "fresh session must receive turn image block: {plain_text}");
    assert!(plain_text.contains("[Attached file: note.md]\n# Notes\nplover"), "fresh session must receive inline text attachment: {plain_text}");
    let (_, plain_files_raw) = plain_text.rsplit_once(" files=").expect("files suffix");
    let plain_files: Value = serde_json::from_str(plain_files_raw).expect("files json");
    assert_eq!(plain_files, json!([expected_paper]), "fresh session must receive resource_link file block");
}

/// Review 2 P1: a `tool_call` with status `pending`, omitted status (ACP default `pending`), or `in_progress` counts
/// as open; when `session/request_permission` arrives after crossing the compaction trigger, Mixdog answers it
/// normally (never deferring or freezing), lets the call finish with its real result, and rolls over at the quiet
/// point after it completes.
#[tokio::test]
async fn mid_turn_compaction_does_not_freeze_on_pending_or_permission_held_agent_call() {
    for mode in ["pending", "nostatus", "inprogress", "after_nostatus"] {
        let world = World::official(&[]);
        let surface = Surface::default();
        surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns { summary: Some(Ok("P1_SUMMARY")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };

        let end = world.ask(&surface, &format!("pendingpermcompact {mode} 260687 1048576"), turns).await;
        let text = completed_text(&end);
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mode={mode}: mid-turn compaction fires once after p1 completes");
        assert!(text.contains("resumed=false"), "mode={mode}: fresh session continued: {text}");
        assert_eq!(world.logged("start acp"), 2, "mode={mode}: rollover retires old !closes server: {:?}", world.log());
        assert!(text.contains("P1_SUMMARY"), "mode={mode}: fresh session received summary: {text}");

        let log = world.log();
        let done_idx =
            log.iter().position(|line| line == "pending-perm-p1-completed").unwrap_or_else(|| panic!("mode={mode}: p1 must complete before cancel: {log:?}"));
        let cancel_idx = log.iter().position(|line| line == "session/cancel").unwrap_or_else(|| panic!("mode={mode}: missing session/cancel: {log:?}"));
        assert!(done_idx < cancel_idx, "mode={mode}: session/cancel ({cancel_idx}) must follow p1 completion ({done_idx}): {log:?}");

        let tool_rows = tool_rows(&surface);
        assert_eq!(tool_rows.len(), 1, "mode={mode}: p1 committed once: {tool_rows:?}");
        assert_eq!(tool_rows[0].get("toolKind").and_then(Value::as_str), Some("normal"), "mode={mode}: p1 keeps its real normal result: {:?}", tool_rows[0]);
        assert!(tool_rows[0].to_string().contains("P1_APPROVED_RESULT"), "mode={mode}: p1 keeps its real output: {:?}", tool_rows[0]);
    }
}

/// If a permission request was approved before `usage_update` crossed the trigger, the agent may execute the tool
/// without emitting an intermediate `in_progress` update: Mixdog waits for its completion so its real result commits
/// before rolling over.
#[tokio::test]
async fn mid_turn_compaction_waits_for_approved_permission_call_without_in_progress_update() {
    let world = World::official(&[]);
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns { summary: Some(Ok("APPROVED_PERM_SUMMARY")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };

    let end = world.ask(&surface, "approvedpermcompact 260687 1048576", turns).await;
    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once after approved call completes");
    assert!(text.contains("resumed=false"), "fresh session continued: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());
    assert!(text.contains("APPROVED_PERM_SUMMARY"), "fresh session received summary: {text}");

    let tool_rows = tool_rows(&surface);
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("APPROVED_CMD_OUTPUT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "approved call must keep its real completed result: {tool_rows:?}"
    );
}

/// Review 2 P2 / no quiet point before turn end: when an open call `bg1` remains open until `end_turn`, no mid-turn
/// rollover occurs, nothing is killed or falsely recorded as error/interrupted, `bg1` is handed off as a normal
/// background call, and the next turn compacts pre-turn.
#[tokio::test]
async fn mid_turn_compaction_skips_rollover_when_open_call_never_reaches_quiet_point_before_turn_end() {
    let world = World::official(&[]);
    let surface1 = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns1 =
        Turns { summary: Some(Ok("SHOULD_NOT_ROLL_OVER_MID_TURN")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };

    let end1 = world.ask(&surface1, "bgneverquietcompact 260687 1048576", turns1).await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "turn must complete normally without mid-turn rollover: {end1:?}");
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "no mid-turn rollover without a quiet point");

    let tool_rows = tool_rows(&surface1);
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("C1_REAL_RESULT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "completed call c1 keeps its real result: {tool_rows:?}"
    );
    assert!(
        tool_rows
            .iter()
            .any(|row| row.to_string().contains("Still running in the agent's background.") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "open call bg1 handed off normally as background, never error: {tool_rows:?}"
    );

    // Next turn compacts pre-turn onto a fresh session.
    let surface2 = Surface::default();
    let turns2 = Turns {
        summary: Some(Ok("NEXT_TURN_PRE_COMPACT_SUMMARY")),
        auto_compact: true,
        last_context_tokens: Some(260_687),
        context_window: Some(1_048_576),
        ..Turns::default()
    };
    let end2 = within(
        "pre-turn compaction after non-quiet turn",
        world.serve_with(
            &surface2,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-1")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns2,
        ),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains("resumed=false") && text2.contains("NEXT_TURN_PRE_COMPACT_SUMMARY"), "next turn compacted pre-turn: {text2}");
    assert_eq!(world.logged("start acp"), 2, "pre-turn compaction retires old !closes server: {:?}", world.log());
}

/// When a Mixdog tool and an agent-owned tool are both in flight as `usage_update` crosses the trigger, `slow`
/// finishing first while `a1` is still open delivers its real answer normally (nothing deferred/refused), and rollover
/// occurs at the quiet point once `a1` completes too with both real results committed.
#[tokio::test]
async fn mid_turn_compaction_waits_for_parallel_mixdog_and_agent_calls_to_both_commit() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("PARALLEL_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    // `slow` ends once the turn has read the report the agent makes while `slow` and `a1` run; `a1` ends after `slow`'s answer.
    let release = async {
        surface.until_context(260_687).await;
        tools.release.add_permits(1);
    };
    let (end, ()) = tokio::join!(world.ask(&surface, "parallelcompact 260687 1048576 slow", turns), release);

    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once after both parallel calls finish");
    assert!(text.contains("resumed=false") && text.contains("PARALLEL_SUMMARY"), "fresh session continued: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());

    let log = world.log();
    assert!(log.iter().any(|line| line == "parallel-slow-answered"), "slow answer must be delivered while a1 is still open: {log:?}");
    let done_idx = log.iter().position(|line| line == "parallel-a1-completed").expect("a1 completed logged");
    let cancel_idx = log.iter().position(|line| line == "session/cancel").expect("session/cancel logged");
    assert!(done_idx < cancel_idx, "session/cancel ({cancel_idx}) must wait for a1 ({done_idx}): {log:?}");

    let tool_rows = tool_rows(&surface);
    assert_eq!(tool_rows.len(), 2, "both slow and a1 committed their tool result rows: {tool_rows:?}");
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("PARALLEL_A1_RESULT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "parallel agent call keeps its real result: {tool_rows:?}"
    );
}

/// Cancelling a turn while waiting for a quiet point closes the open call as cancelled error, settles progress, and
/// returns `TurnEnd::Interrupted` without rolling over.
#[tokio::test]
async fn cancel_during_mid_turn_compaction_drain_stops_cleanly() {
    let world = World::official(&[]);
    let surface = Surface::default();
    let cancel = CancellationToken::new();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let (progress, watched) = tokio::sync::watch::channel(mixdog_core_run::run_host::progress::RunProgress::default());
    let turns = Turns {
        summary: Some(Ok("SHOULD_NOT_COMPACT")),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        progress: Some(progress),
        ..Turns::default()
    };

    let cancel_trigger = cancel.clone();
    // The user stops the turn once it has read the report the agent makes while `a1` is open.
    let stop = async {
        surface.until_context(260_687).await;
        cancel_trigger.cancel();
    };
    let serving = within(
        "cancel while waiting for quiet point",
        world.serve_with(&surface, json!({ "role": "user", "content": "canceldraincompact 260687 1048576" }), None, Some("RULES"), "default", cancel, turns),
    );
    let (end, ()) = tokio::join!(serving, stop);

    assert!(matches!(end, TurnEnd::Interrupted), "expected TurnEnd::Interrupted, got {end:?}");
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "user cancel must not trigger mid-turn rollover");
    assert_eq!(watched.borrow().stage().as_deref(), Some("done"), "progress must settle to done on cancel");

    let tool_rows = tool_rows(&surface);
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("Cancelled") && row.get("toolKind").and_then(Value::as_str) == Some("error")),
        "open call closed as cancelled error: {tool_rows:?}"
    );
}

/// The tool rows the turn committed, in order.
fn tool_rows(surface: &Surface) -> Vec<Value> {
    surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Commit(item) if item.body.get("role").and_then(Value::as_str) == Some("tool") => Some(item.body),
            _ => None,
        })
        .collect()
}
