//! Route switches, wedged or replaced shared servers, and their recovery.

use super::*;

/// A route that leaves the official preset while a turn runs (the switch takes effect at the next turn) does not cut the
/// turn off: the session ends once the turn is over. A session taken off the server with its prompt open has that prompt
/// cancelled there.
#[tokio::test]
async fn a_route_switch_during_a_turn_ends_the_session_after_it_and_a_detached_prompt_is_cancelled() {
    let world = World::of(&["antigravity", "antigravity-cli"], &[], |_, _| {});
    let writer = AgentRouteWriter { inner: Arc::new(Routes::default()), agents: world.agents.clone() };
    let route = json!({ "provider": "acp-antigravity-cli", "model": "claude-opus-5-5" }).as_object().cloned().expect("a route");
    let (working, stop) = (Surface::default(), CancellationToken::new());
    let thread = thread();
    let hanging = world.prompt(&thread, &working, "hang", None, stop.clone());
    let switch = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        writer.set_route_state(&thread, route.clone());
        let session = world.agents.running(&thread).expect("the session stays for its turn");
        assert!(!session.gone().is_cancelled());
        stop.cancel();
        session
    };
    let (end, session) = within("the turn", async { tokio::join!(hanging, switch) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    within("the session's end", session.gone().cancelled()).await;

    // On a shared server that supports `session/close`, a session that stays keeps it running while B's session is
    // taken off it mid-prompt.
    let shared = World::build(&[], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let (keeper, other) = (ThreadId::from("sess_keeper"), ThreadId::from("sess_b"));
    assert!(shared.answer_in(&keeper, &shared.cwd(), "whoami").await.starts_with("session=sess-1"));
    let surface = Surface::default();
    let cwd = shared.cwd();
    let hanging = shared.prompt_in(&other, &cwd, &surface, "hang", None, CancellationToken::new());
    let release = async {
        surface.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        shared.agents.release(&other);
    };
    let (end, ()) = within("the released turn", async { tokio::join!(hanging, release) }).await;
    assert!(matches!(end, TurnEnd::Failed { .. }), "{end:?}");
    // Only the official server logs a method again with its session's id; B's is the one prompt open here.
    shared.logs("session/cancel").await;
    assert!(shared.answer_in(&keeper, &shared.cwd(), "whoami").await.starts_with("session=sess-1"), "the server serves the keeper on");
}

/// A turn whose call of a Mixdog tool waits on its approval card ends at once when its session leaves the shared server:
/// the call gets its row, and nothing waits for the agent's deadline.
#[tokio::test]
async fn a_turn_whose_mixdog_call_waits_on_its_card_ends_when_its_session_leaves_the_shared_server() {
    let (world, tools) = handing_in(World::official_shared(&[]));
    let surface = Surface::default();
    surface.0.holds_asks.store(true, Ordering::SeqCst);
    let thread = thread();
    let calling = world.prompt_with(&thread, &surface, r#"tool shell {"command":"ls"}"#, None, CancellationToken::new(), Some(tools.calls(&surface)));
    let release = async {
        surface.until_asked().await;
        world.agents.release(&thread);
    };
    let (end, ()) = within("the turn's end", async { tokio::join!(calling, release) }).await;
    assert!(matches!(&end, TurnEnd::Failed { message, .. } if message == "The agent's session was closed."), "{end:?}");
    let rows = surface.rows();
    assert!(rows.iter().any(|row| row["content"] == "The agent's session ended before this call did."), "{rows:?}");
}

/// A session taken off a surviving shared server while the server's question about one of its calls is open has that
/// question answered (cancelled): the server goes on serving the others.
#[tokio::test]
async fn a_question_of_a_session_taken_off_the_shared_server_is_answered_cancelled() {
    let world = World::build(&[], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let in_b = world.folder("b");
    assert!(world.answer_in(&b, &in_b, "whoami").await.starts_with("session=sess-1"));
    let surface = Surface::default();
    surface.0.holds_asks.store(true, Ordering::SeqCst);
    let cwd = world.cwd();
    let asking = world.prompt_in(&a, &cwd, &surface, "permission", None, CancellationToken::new());
    let release = async {
        while surface.0.asks.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        world.agents.release(&a);
    };
    let (end, ()) = within("the turn's end", async { tokio::join!(asking, release) }).await;
    assert!(matches!(end, TurnEnd::Failed { .. }), "{end:?}");
    world.logs("permission answered sess-2 cancelled").await;
    assert!(world.answer_in(&b, &in_b, "whoami").await.starts_with("session=sess-1"), "the server serves B on");
}

/// An answer given while a line of Mixdog's own still goes into the shared server's input (a prompt four times what the
/// input queue holds, of which the agent has read only the start) waits its turn behind it and goes in once the agent
/// reads on: the session it is of is not given up, and the agent gets it after that prompt.
#[tokio::test]
async fn an_answer_behind_a_line_still_going_into_the_shared_input_waits_its_turn_and_gives_no_session_up() {
    let world = World::build(&[("FAKE_AGENT_HOLD_LONG", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let (in_a, in_b) = (world.folder("a"), world.folder("b"));
    let asking = Surface::default();
    asking.0.holds_asks.store(true, Ordering::SeqCst);
    let stop = CancellationToken::new();
    let asked = world.prompt_in(&b, &in_b, &asking, "permission", None, stop.clone());
    tokio::pin!(asked);
    within("B's card", async {
        tokio::select! {
            end = &mut asked => panic!("B's turn ended before its card: {end:?}"),
            () = asking.until_asked() => {}
        }
    })
    .await;

    let (long, prompted) = (format!("long {}", "x".repeat(4 << 20)), Surface::default());
    let prompting = world.prompt_in(&a, &in_a, &prompted, &long, None, CancellationToken::new());
    tokio::pin!(prompting);
    let reading = within("the start of A's prompt", async {
        tokio::select! {
            end = &mut prompting => panic!("A's turn ended before the agent read its prompt: {end:?}"),
            held = world.events.told("a long line arrives") => held,
        }
    })
    .await;
    // B's stop refuses its question while the rest of A's prompt still goes into the input.
    stop.cancel();
    assert_eq!(within("B's stopped turn", &mut asked).await, TurnEnd::Interrupted);

    drop(reading);
    let said = within("A's turn", &mut prompting).await;
    assert!(completed_text(&said).starts_with("session=sess-2 "), "{said:?}");
    drop(world.events.told("permission answered sess-1 cancelled").await);
    let session = world.agents.running(&b).expect("B keeps its session");
    assert!(!session.gone().is_cancelled(), "B's session was not given up");
    assert_eq!(session.connection.handle(), world.agents.running(&a).expect("A's session").connection.handle(), "both stay on the one server");
}

/// A build is not replaced while a server of it is still ending or a sign-in runs on it, and the daemon's start clears
/// away the builds that are not the installed one and the staging homes of sign-ins that did not end.
#[tokio::test]
async fn a_build_is_not_replaced_while_a_process_of_it_still_runs_and_the_start_sweeps_what_updates_left() {
    let world = World::official(&[("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_AUTH_HANGS", "1")]);
    #[allow(clippy::disallowed_methods, reason = "the fake names the version of the build it was unpacked as")]
    std::fs::write(world.dir.path().join("version"), "1.5.3").expect("the fake's version");
    world.registry.offer("1.5.3", ARCHIVE);

    // A sign-in runs on the build.
    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    world.checked().await;
    assert!(world.registry.downloads().is_empty(), "no update under a sign-in");
    login.cancel();
    within("the sign-in's end", async {
        while !staging_homes(&world).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    // A server of the build is still ending: it is held after its input ended.
    world.answer_in(&thread(), &world.cwd(), "whoami").await;
    world.agents.release_all();
    let (_, ending) = world.events.after("held eof ").await;
    world.checked().await;
    assert!(world.registry.downloads().is_empty(), "no update under a server that is still ending");
    drop(ending);
    let update = async {
        while world.registry.downloads().is_empty() {
            world.checked().await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    // A server started to learn what the new build tells of itself is let go at once.
    let let_go = async {
        loop {
            drop(world.events.after("held eof ").await);
        }
    };
    within("the update once nothing of the build runs", async {
        tokio::select! {
            () = update => {}
            () = let_go => {}
        }
    })
    .await;
    assert_eq!(world.agents.status()["agents"][0]["version"], "1.5.3");

    let builds = builds_of(&world);
    let homes = world.dir.path().join("acp-agents").join("homes");
    #[allow(clippy::disallowed_methods, reason = "a test leaves what earlier runs left")]
    for left in [builds.join("1.5.1"), builds.join(".staging-left"), homes.join("antigravity.login-left")] {
        std::fs::create_dir_all(left.join("inside")).expect("a folder left behind");
    }
    within("the sweep", world.agents.sweep_leftovers()).await;
    assert!(!exists(&builds.join("1.5.1")) && !exists(&builds.join(".staging-left")) && !exists(&homes.join("antigravity.login-left")));
    assert!(exists(&builds.join("1.5.3")) && exists(&homes.join("antigravity")), "the installed build and the agent's home stay");
}

/// A turn that finds the official server signed out forgets what it told of itself on disk too: the next start of the app
/// does not read it ready from what it told before, and starts it to learn its state.
#[tokio::test]
async fn a_turn_that_finds_the_official_server_signed_out_forgets_what_it_told_across_a_restart() {
    let mut world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let home = home_of(world.dir.path(), "antigravity").join("antigravity-acp");
    #[allow(clippy::disallowed_methods, reason = "the server's sign-in is gone, as the user left it outside the app")]
    std::fs::remove_dir_all(&home).expect("the home's sign-in");
    let end = world.ask(&Surface::default(), "hello", Turns::default()).await;
    assert!(matches!(end, TurnEnd::Failed { code: Some(-32000), .. }), "{end:?}");
    assert!(read_json(&probe_cache(world.dir.path())).get("antigravity").is_none());

    sign_in_home(world.dir.path(), "antigravity");
    world.restart();
    assert_eq!(world.checked().await["state"], "ready");
    assert_eq!(world.logged("start acp"), 2, "the turn's server, then a start to learn its state: {:?}", world.log());
}

/// The app's stop while the shared server starts: the opens waiting for it end at once, it is closed, and the stop waits
/// for it.
#[tokio::test]
async fn the_apps_stop_during_a_servers_start_refuses_its_waiters_and_waits_for_it() {
    let world = World::official_shared(&[("FAKE_AGENT_HOLD_INIT", "1"), ("FAKE_AGENT_HOLD_EOF", "1")]);
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let opens = async {
        tokio::join!(world.agents.session(&a, &world.preset, world.cwd(), None, None), world.agents.session(&b, &world.preset, world.cwd(), None, None))
    };
    let stop = async {
        let _starting = world.events.told("held initialize").await;
        let mut stopping = Box::pin(world.agents.shutdown());
        let ending = tokio::select! {
            () = &mut stopping => panic!("the stop did not wait for the server's end"),
            (_, ending) = world.events.after("held eof ") => ending,
        };
        drop(ending);
        stopping.await;
    };
    let ((opened_a, opened_b), ()) = within("the opens and the stop", async { tokio::join!(opens, stop) }).await;
    assert!(matches!(opened_a, Err(Refusal::Closed)) && matches!(opened_b, Err(Refusal::Closed)));
    assert!(world.processes.list().iter().all(|process| process.exit == Some(CLOSED)), "{:?}", world.log());
    assert_eq!(world.logged("start acp"), 1);
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// A sign-in that hands over while the shared server still starts takes that server out of use: the open that waited for
/// it opens on a new server, not on the one of the account left.
#[tokio::test]
async fn an_open_waiting_for_a_server_retired_by_a_sign_in_opens_on_a_new_server() {
    let world =
        World::official_shared(&[("FAKE_AGENT_HOLD_INIT", "1"), ("FAKE_AGENT_ACCOUNT", "the new account"), ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page")]);
    let answers_initialize = async { drop(world.events.told("held initialize").await) };
    let (login, ()) = tokio::join!(within("the sign-in's start", world.agents.begin_login(&world.preset)), answers_initialize);
    let login = login.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    let thread = thread();
    let opening = world.agents.session(&thread, &world.preset, world.cwd(), None, None);
    let hand_over = async {
        let starting = world.events.told("held initialize").await;
        #[allow(clippy::disallowed_methods, reason = "the user signs in on the page")]
        std::fs::write(world.dir.path().join("signed-in-on-the-page"), "").expect("the sign-in");
        let signed_in = login_state(login.as_ref(), LoginState::is_terminal).await;
        // The new server's.
        drop(world.events.told("held initialize").await);
        drop(starting);
        signed_in
    };
    let (opened, signed_in) = within("the open and the sign-in", async { tokio::join!(opening, hand_over) }).await;
    assert_eq!(signed_in, LoginState::Done { account: None });
    let session = opened.unwrap_or_else(|refusal| panic!("the open is refused: {refusal:?}"));
    assert!(!session.connection.exited().is_cancelled());
    assert_eq!(world.logged("start acp"), 3, "the sign-in's server, the server retired while it started, a new one: {:?}", world.log());
}

/// A turn waiting on an approval card ends when its session leaves the shared server, instead of waiting on the card.
#[tokio::test]
async fn a_turn_waiting_on_an_approval_card_ends_when_its_session_leaves_the_shared_server() {
    let world = World::official_shared(&[]);
    let surface = Surface::default();
    surface.0.holds_asks.store(true, Ordering::SeqCst);
    let thread = thread();
    let asking = world.prompt(&thread, &surface, "permission", None, CancellationToken::new());
    let release = async {
        surface.until_asked().await;
        world.agents.release(&thread);
    };
    let (end, ()) = within("the turn's end", async { tokio::join!(asking, release) }).await;
    assert!(matches!(&end, TurnEnd::Failed { message, .. } if message == "The agent's session was closed."), "{end:?}");
}

/// Stopping a turn whose ACP agent never answers `session/cancel` ends the turn promptly and lets the next turn
/// recover after a bounded grace on both per-session (`antigravity-cli`) and shared-server (`antigravity`) agents,
/// leaving other threads on the shared server untouched.
#[tokio::test]
async fn unanswered_session_cancel_ends_turn_promptly_and_recovers_next_turn() {
    let per_session = World::new(&[("FAKE_AGENT_SILENT_CANCEL", "1")]);
    per_session.agents.set_cancel_close_grace(Duration::from_millis(150));
    let end = per_session.hang_until_stopped(&Surface::default()).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let stuck = per_session.agents.running(&thread()).expect("stuck session").connection.handle().clone();
    let recovered = within("per-session recovery", per_session.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&recovered).starts_with("session=sess-1"), "{recovered:?}");
    let fresh = per_session.agents.running(&thread()).expect("fresh session").connection.handle().clone();
    assert_ne!(fresh, stuck, "stuck child process replaced after cancel grace");
    // Three processes ran in ACP mode: the CLI readiness check, the stuck session, and its replacement.
    assert_eq!(per_session.logged("start acp"), 3, "stuck child process replaced after cancel grace: {:?}", per_session.log());

    let shared = World::build(&[("FAKE_AGENT_SILENT_CANCEL", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    shared.agents.set_cancel_close_grace(Duration::from_millis(150));
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let cwd = shared.cwd();
    assert!(shared.answer_in(&b, &cwd, "whoami").await.starts_with("session=sess-1"));

    let (working, stop) = (Surface::default(), CancellationToken::new());
    let hanging = shared.prompt_in(&a, &cwd, &working, "hang", None, stop.clone());
    let cancel_a = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        stop.cancel();
    };
    let (ended, ()) = within("shared cancel", async { tokio::join!(hanging, cancel_a) }).await;
    assert_eq!(ended, TurnEnd::Interrupted);

    // Passing the stuck session id as stored must still open a fresh session on the shared server instead of hanging
    // or reattaching to the unanswered prompt, while thread B keeps its session on the same server.
    let recovered_a = within("shared recovery", shared.prompt_in(&a, &cwd, &Surface::default(), "whoami", Some("sess-2"), CancellationToken::new())).await;
    let text_a = completed_text(&recovered_a);
    assert!(text_a.starts_with("session=sess-3 resumed=false"), "{text_a:?}");
    assert!(shared.answer_in(&b, &cwd, "whoami").await.starts_with("session=sess-1"));
    assert_eq!(shared.logged("start acp"), 2, "probe plus one shared server kept alive for thread B: {:?}", shared.log());
}

/// On a shared server, dropping a stuck cancelled session after `cancel_close_grace` and stopping during post-open
/// `hand_over()` invalidates `SESSION_KEY` in the header and prevents the next turn from reattaching to the stuck session.
#[tokio::test]
async fn shared_server_invalidates_stored_session_key_on_cancel_grace_and_post_open_stop() {
    let world = World::build(&[("FAKE_AGENT_SILENT_CANCEL", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    world.agents.set_cancel_close_grace(Duration::from_millis(150));
    let other = ThreadId::from("sess_b");
    let cwd = world.cwd();
    assert!(world.answer_in(&other, &cwd, "whoami").await.starts_with("session=sess-1"));

    // Thread's turn hangs and is stopped while the agent ignores `session/cancel` (stuck on sess-2).
    let (working, stop) = (Surface::default(), CancellationToken::new());
    let hanging = world.serve_with(&working, json!({ "role": "user", "content": "hang" }), None, Some("RULES"), "default", stop.clone(), Turns::default());
    let cancel_turn = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        stop.cancel();
    };
    let (ended, ()) = within("shared hang cancel", async { tokio::join!(hanging, cancel_turn) }).await;
    assert_eq!(ended, TurnEnd::Interrupted);

    // Next turn drops stuck sess-2 after grace, opens a fresh session, and is stopped during hand_over() before
    // `SESSION_KEY` can be updated: `SESSION_KEY` must be unset in the header.
    let stop_handover = CancellationToken::new();
    let surface = Surface::default();
    let interrupted = within(
        "post-open hand_over stop",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-2")),
            Some("RULES"),
            "default",
            stop_handover.clone(),
            Turns { stops_summary: Some(stop_handover), ..Turns::default() },
        ),
    )
    .await;
    assert_eq!(interrupted, TurnEnd::Interrupted);
    let unset_session = surface.events().into_iter().any(|event| matches!(event, Event::Header(change) if change.unset.iter().any(|k| k == SESSION_KEY)));
    assert!(unset_session, "expected SESSION_KEY unset header change, got {:?}", surface.events());

    // Even if a subsequent turn still supplies stale `sess-2`, the abandoned session is skipped and a fresh session opens.
    let recovered = within(
        "fresh session after abandoned sess-2",
        world.serve_with(
            &Surface::default(),
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-2")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            Turns::default(),
        ),
    )
    .await;
    let text = completed_text(&recovered);
    assert!(text.contains("resumed=false"), "must not reattach to abandoned sess-2: {text:?}");
    assert!(!text.contains("session=sess-2"), "must not reuse sess-2: {text:?}");
    assert!(world.answer_in(&other, &cwd, "whoami").await.starts_with("session=sess-1"));
}

/// When a shared server wedges (ignores `session/cancel`), recovery immediately unsets the abandoned `SESSION_KEY` header
/// before blocking on `session/new`, retires the wedged server once the abandoned session leaves it, and recovers on a
/// fresh shared server whose `session/new` is answered however long it takes.
#[tokio::test]
async fn wedged_shared_server_unsets_abandoned_header_promptly_and_recovers_past_stalled_session_new() {
    let world = World::official_shared(&[("FAKE_AGENT_SILENT_CANCEL", "1")]);
    world.agents.set_cancel_close_grace(Duration::from_millis(100));

    // Start a hanging turn on the shared server and stop it while the server ignores `session/cancel` (sess-1 stuck).
    let (working, stop) = (Surface::default(), CancellationToken::new());
    let hanging = world.serve_with(&working, json!({ "role": "user", "content": "hang" }), None, Some("RULES"), "default", stop.clone(), Turns::default());
    let cancel_turn = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        stop.cancel();
    };
    let (ended, ()) = within("shared hang cancel", async { tokio::join!(hanging, cancel_turn) }).await;
    assert_eq!(ended, TurnEnd::Interrupted);

    let wedged_session = world.agents.running(&thread()).expect("stuck session");
    let wedged_conn = wedged_session.connection.clone();
    let wedged_handle = wedged_conn.handle().clone();

    // Wedge `session/new` on the existing shared server using the dynamic `fake-agent.env` gate file.
    let env_path = world.dir.path().join("fake-agent.env");
    let gate_file = world.dir.path().join("unblock-new");
    #[allow(clippy::disallowed_methods, reason = "test updates fake-agent.env to stall session/new on the wedged server")]
    {
        let mut content = std::fs::read_to_string(&env_path).expect("read fake-agent.env");
        content.push_str(&format!("\nFAKE_AGENT_NEW_UNTIL={}\n", gate_file.display()));
        std::fs::write(&env_path, content).expect("write fake-agent.env");
    }

    let surface = Surface::default();
    let header_unset_while_wedged = Arc::new(AtomicBool::new(false));
    let serve_fut = world.serve_with(
        &surface,
        json!({ "role": "user", "content": "whoami" }),
        Some(held("sess-1")),
        Some("RULES"),
        "default",
        CancellationToken::new(),
        Turns::default(),
    );
    let watch_fut = {
        let surface = surface.clone();
        let wedged_conn = wedged_conn.clone();
        let header_unset_while_wedged = header_unset_while_wedged.clone();
        async move {
            // The abandoned SESSION_KEY must be unset promptly while `session/new` on the wedged server is still pending.
            surface.until(|events| events.iter().any(|event| matches!(event, Event::Header(change) if change.unset.iter().any(|k| k == SESSION_KEY)))).await;
            if !wedged_conn.exited().is_cancelled() {
                header_unset_while_wedged.store(true, Ordering::SeqCst);
            }
            // The wedged server retires once the abandoned session left it; then the fresh replacement server answers.
            wedged_conn.exited().cancelled().await;
            #[allow(clippy::disallowed_methods, reason = "test unblocks the replacement shared server")]
            std::fs::write(&gate_file, "go").expect("write gate file");
        }
    };
    let (recovered, ()) = within("wedged shared server recovery", async { tokio::join!(serve_fut, watch_fut) }).await;
    let text = completed_text(&recovered);
    assert!(header_unset_while_wedged.load(Ordering::SeqCst), "abandoned SESSION_KEY must be unset before the wedged server is retired");
    assert!(text.contains("resumed=false"), "fresh session must open after retiring wedged server: {text:?}");
    let fresh_handle = world.agents.running(&thread()).expect("fresh session").connection.handle().clone();
    assert_ne!(fresh_handle, wedged_handle, "wedged shared server must be replaced with a fresh server process");
}

/// Repeated silent cancels on a shared server with a live sibling clean up abandoned prompt ids from
/// `Connection::sent` immediately on detach instead of leaking one entry per recovery forever.
#[tokio::test]
async fn repeated_silent_cancels_on_shared_server_do_not_leak_connection_sent_ids() {
    let world = World::build(&[("FAKE_AGENT_SILENT_CANCEL", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    world.agents.set_cancel_close_grace(Duration::from_millis(60));
    let other = ThreadId::from("sess_sibling");
    let cwd = world.cwd();
    assert!(world.answer_in(&other, &cwd, "whoami").await.starts_with("session=sess-1"));
    let shared_conn = world.agents.running(&other).expect("sibling session").connection.clone();

    for round in 0..5 {
        let (working, stop) = (Surface::default(), CancellationToken::new());
        let hanging = world.serve_with(&working, json!({ "role": "user", "content": "hang" }), None, Some("RULES"), "default", stop.clone(), Turns::default());
        let cancel_turn = async {
            working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
            stop.cancel();
        };
        let (ended, ()) = within("silent cancel round", async { tokio::join!(hanging, cancel_turn) }).await;
        assert_eq!(ended, TurnEnd::Interrupted);
        let stuck_id = world.agents.running(&thread()).expect("stuck session").session_id.clone();

        let recovered = within(
            "recovery after silent cancel",
            world.serve_with(
                &Surface::default(),
                json!({ "role": "user", "content": "whoami" }),
                Some(held(&stuck_id)),
                Some("RULES"),
                "default",
                CancellationToken::new(),
                Turns::default(),
            ),
        )
        .await;
        let _ = completed_text(&recovered);
        assert_eq!(shared_conn.sent_len(), 0, "abandoned prompt ids leaked into Connection::sent on round {round}");
    }
    assert!(world.answer_in(&other, &cwd, "whoami").await.starts_with("session=sess-1"));
    assert_eq!(shared_conn.sent_len(), 0);
}

/// When a wedged shared server is replaced by a fresh process that allocates the exact same
/// `sessionId` (`sess-1`) as the abandoned stored session and has the same prompt digest, recovery must
/// still run conversation handoff (sending the summary) and restore the cleared `SESSION_KEY` header.
#[tokio::test]
async fn replacement_shared_server_with_same_session_id_still_runs_handoff_and_restores_header() {
    let world = World::official_shared(&[("FAKE_AGENT_SILENT_CANCEL", "1")]);
    world.agents.set_cancel_close_grace(Duration::from_millis(80));

    // Turn 1 opens `sess-1` on the initial shared server and hangs until Stop (leaving `sess-1` stuck).
    let (working, stop) = (Surface::default(), CancellationToken::new());
    let hanging = world.serve_with(&working, json!({ "role": "user", "content": "hang" }), None, Some("RULES"), "default", stop.clone(), Turns::default());
    let cancel_turn = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        stop.cancel();
    };
    let (ended, ()) = within("shared hang cancel", async { tokio::join!(hanging, cancel_turn) }).await;
    assert_eq!(ended, TurnEnd::Interrupted);

    let wedged_conn = world.agents.running(&thread()).expect("stuck session").connection.clone();
    let stored_same_prompt = Stored { session_id: "sess-1".into(), prompt: Some(mixdog_acp::session::digest("RULES")) };

    // Stall `session/new` on the wedged server until it is retired, then unblock the fresh replacement server
    // (whose first `session/new` allocates `sess-1` again!).
    let env_path = world.dir.path().join("fake-agent.env");
    let gate_file = world.dir.path().join("unblock-handoff");
    #[allow(clippy::disallowed_methods, reason = "test updates fake-agent.env to stall session/new on wedged server")]
    {
        let mut content = std::fs::read_to_string(&env_path).expect("read fake-agent.env");
        content.push_str(&format!("\nFAKE_AGENT_NEW_UNTIL={}\n", gate_file.display()));
        std::fs::write(&env_path, content).expect("write fake-agent.env");
    }

    let surface = Surface::default();
    let hand_over_calls = Arc::new(AtomicUsize::new(0));
    let serve_fut = world.serve_with(
        &surface,
        json!({ "role": "user", "content": "echo" }),
        Some(stored_same_prompt),
        Some("RULES"),
        "default",
        CancellationToken::new(),
        Turns { summary: Some(Ok("PRIOR CONVERSATION SUMMARY")), hand_over_calls: Some(hand_over_calls.clone()), ..Turns::default() },
    );
    let watch_fut = async {
        wedged_conn.exited().cancelled().await;
        #[allow(clippy::disallowed_methods, reason = "test unblocks replacement server")]
        std::fs::write(&gate_file, "go").expect("write gate file");
    };
    let (recovered, ()) = within("replacement handoff with colliding session id", async { tokio::join!(serve_fut, watch_fut) }).await;
    let text = completed_text(&recovered);

    assert_eq!(world.agents.running(&thread()).expect("replacement session").session_id, "sess-1", "replacement server reused sess-1");
    assert_eq!(hand_over_calls.load(Ordering::SeqCst), 1, "replacement server's fresh session must run conversation handoff even on colliding session_id");
    assert!(text.contains("PRIOR CONVERSATION SUMMARY"), "replacement session prompt must include conversation summary: {text:?}");

    // Verify SESSION_KEY was unset for the abandoned session and then restored on the fresh replacement session.
    let header_events: Vec<HeaderChange> = surface
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Header(change) => Some(change),
            _ => None,
        })
        .collect();
    let unset_pos = header_events.iter().position(|change| change.unset.iter().any(|k| k == SESSION_KEY)).expect("abandoned header unset");
    let restore_pos = header_events
        .iter()
        .rposition(|change| change.set.get(SESSION_KEY).and_then(|v| v.get("sessionId")).and_then(Value::as_str) == Some("sess-1"))
        .expect("replacement SESSION_KEY header must be restored even with identical sessionId and prompt digest");
    assert!(restore_pos > unset_pos, "restored header must follow abandoned unset: {header_events:?}");
}

/// When `session/new` opens a fresh handle with the same `sessionId` as the stored header,
/// and model selection fails before the prompt carrying the handoff is ever sent, retrying with a valid
/// model reuses the cached handle and still runs conversation handoff and restores `SESSION_KEY`
/// (clearing `handoff_pending` only once that prompt is actually sent).
#[tokio::test]
async fn reused_handle_after_failed_model_selection_still_runs_handoff_and_restores_header() {
    let world = World::of(&["antigravity"], &[("FAKE_AGENT_SILENT_CANCEL", "1")], |preset, _| {
        preset.quirks.model_scope = mixdog_acp::preset::ModelScope::ExceptPrefixes(Vec::new());
    });
    world.agents.set_cancel_close_grace(Duration::from_millis(80));

    // Turn 1: open `sess-1` on the initial shared server and leave it stuck on Stop.
    let (working, stop) = (Surface::default(), CancellationToken::new());
    let hanging = world.serve_with(&working, json!({ "role": "user", "content": "hang" }), None, Some("RULES"), "default", stop.clone(), Turns::default());
    let cancel_turn = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        stop.cancel();
    };
    let (ended, ()) = within("shared hang cancel", async { tokio::join!(hanging, cancel_turn) }).await;
    assert_eq!(ended, TurnEnd::Interrupted);

    let wedged_conn = world.agents.running(&thread()).expect("stuck session").connection.clone();
    let stored_same_prompt = Stored { session_id: "sess-1".into(), prompt: Some(mixdog_acp::session::digest("RULES")) };

    // Ending the abandoned session retires the wedged server; `session/new` waits until it has exited, so the fresh
    // replacement server allocates `sess-1`.
    let env_path = world.dir.path().join("fake-agent.env");
    let gate_file = world.dir.path().join("unblock-model-fail-handoff");
    #[allow(clippy::disallowed_methods, reason = "test holds session/new until the wedged server exits")]
    {
        let mut content = std::fs::read_to_string(&env_path).expect("read fake-agent.env");
        content.push_str(&format!("\nFAKE_AGENT_NEW_UNTIL={}\n", gate_file.display()));
        std::fs::write(&env_path, content).expect("write fake-agent.env");
    }

    // Turn 2: recovery opens fresh `sess-1` on the replacement server, summarizes, then fails `select_model("refused")`
    // before the prompt is ever sent, leaving the fresh handle cached in `agents.sessions`.
    let hand_over_calls = Arc::new(AtomicUsize::new(0));
    let fail_surface = Surface::default();
    let fail_fut = world.serve_with(
        &fail_surface,
        json!({ "role": "user", "content": "echo" }),
        Some(stored_same_prompt.clone()),
        Some("RULES"),
        "refused",
        CancellationToken::new(),
        Turns { summary: Some(Ok("PRIOR CONVERSATION SUMMARY")), hand_over_calls: Some(hand_over_calls.clone()), ..Turns::default() },
    );
    let watch_fut = async {
        wedged_conn.exited().cancelled().await;
        #[allow(clippy::disallowed_methods, reason = "test unblocks replacement server")]
        std::fs::write(&gate_file, "go").expect("write gate file");
    };
    let (failed, ()) = within("failed model selection on fresh replacement handle", async { tokio::join!(fail_fut, watch_fut) }).await;
    assert!(
        matches!(&failed, TurnEnd::Failed { message, .. } if message.contains("Unknown model ID: refused")),
        "refused model must fail before sending prompt: {failed:?}"
    );
    let cached = world.agents.running(&thread()).expect("fresh handle remains cached after model failure");
    assert_eq!(cached.session_id, "sess-1");
    assert!(cached.handoff_pending(), "handoff_pending must stay true when prompt was never sent");
    assert_eq!(hand_over_calls.load(Ordering::SeqCst), 1);

    // Turn 3: retry with a valid model and identical stored sessionId/prompt digest.
    // `resolve_running` reuses `cached` (`header_cleared == false`), yet `handoff_pending` is still true so handoff
    // must run, deliver the summary, restore SESSION_KEY, and clear `handoff_pending`.
    let retry_surface = Surface::default();
    let recovered = within(
        "retry after failed model selection",
        world.serve_with(
            &retry_surface,
            json!({ "role": "user", "content": "echo" }),
            Some(stored_same_prompt.clone()),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            Turns { summary: Some(Ok("PRIOR CONVERSATION SUMMARY")), hand_over_calls: Some(hand_over_calls.clone()), ..Turns::default() },
        ),
    )
    .await;
    let text = completed_text(&recovered);
    assert!(text.contains("PRIOR CONVERSATION SUMMARY"), "reused handle must still send conversation handoff: {text:?}");
    assert_eq!(hand_over_calls.load(Ordering::SeqCst), 2);
    assert!(!cached.handoff_pending(), "handoff_pending must clear once the prompt carrying handoff is sent");
    let restored = retry_surface.events().into_iter().any(|event| match event {
        Event::Header(change) => change.set.get(SESSION_KEY).and_then(|v| v.get("sessionId")).and_then(Value::as_str) == Some("sess-1"),
        _ => false,
    });
    assert!(restored, "retry on reused handle with pending handoff must restore SESSION_KEY");

    // Turn 4: subsequent turn on the same handle must NOT re-run handoff.
    let followup = within(
        "followup turn after handoff sent",
        world.serve_with(
            &Surface::default(),
            json!({ "role": "user", "content": "echo" }),
            Some(stored_same_prompt),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            Turns { summary: Some(Ok("PRIOR CONVERSATION SUMMARY")), hand_over_calls: Some(hand_over_calls.clone()), ..Turns::default() },
        ),
    )
    .await;
    let followup_text = completed_text(&followup);
    assert!(!followup_text.contains("PRIOR CONVERSATION SUMMARY"), "subsequent turn must not repeat handoff: {followup_text:?}");
    assert_eq!(hand_over_calls.load(Ordering::SeqCst), 2);
}
