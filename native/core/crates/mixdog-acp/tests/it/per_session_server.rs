//! Per-session servers, letting agents go and the standby pool.

use super::*;

/// On a shared server that advertises no close (official Antigravity), a worker let go of while the lead's turn is in
/// flight leaves the lead's turn and session on the server: the lead goes on there, at work and idle, and the server exits
/// by the end of its input only once the lead leaves too.
#[tokio::test]
async fn a_worker_let_go_of_beside_the_leads_turn_leaves_the_lead_on_its_server_until_the_lead_leaves() {
    let (world, tools) = handing_in(World::official_shared(&[]));
    let (lead, worker) = (ThreadId::from("sess_lead"), ThreadId::from("sess_worker"));
    let cwd = world.cwd();

    assert!(world.answer_in(&lead, &cwd, "whoami").await.starts_with("session=sess-1"));
    assert!(world.answer_in(&worker, &cwd, "whoami").await.starts_with("session=sess-2"));
    let server = world.agents.running(&lead).expect("lead session").connection.clone();

    let surface = Surface::default();
    let lead_turn = world.prompt_with(&lead, &surface, r#"tool slow {}"#, Some("sess-1"), CancellationToken::new(), Some(tools.calls(&surface)));
    let release_during_turn = async {
        surface.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        world.agents.release(&worker);
        tools.release.add_permits(1);
    };
    let (end, ()) = within("lead turn finishes while worker released", async { tokio::join!(lead_turn, release_during_turn) }).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");

    let again = within("the lead's next turn", world.prompt_in(&lead, &cwd, &Surface::default(), "whoami", Some("sess-1"), CancellationToken::new())).await;
    assert!(completed_text(&again).starts_with("session=sess-1 "), "{again:?}");
    assert_eq!(world.agents.running(&lead).expect("the lead").connection.handle(), server.handle(), "the lead is neither ended nor moved");
    assert!(!server.exited().is_cancelled());
    assert_eq!((world.logged("start acp"), world.logged("session/resume sess-1")), (1, 0), "{:?}", world.log());

    world.agents.release(&lead);
    within("the server's exit once the lead left", server.exited().cancelled()).await;
    assert_eq!(world.exit_of(server.handle()), Some(CLOSED));
}

/// A search-only session on a shared server that advertises no close leaves what the server keeps for it until the server
/// exits: the idle lead's session stays on that server and goes on there, and the server exits once the lead leaves too.
#[tokio::test]
async fn a_search_only_session_on_a_no_close_shared_server_leaves_the_idle_lead_on_it() {
    use mixdog_tools::web::AcpSearchBackend;

    let world = World::official_shared(&[]);
    let lead = ThreadId::from("sess_lead");
    let cwd = world.cwd();

    assert!(world.answer_in(&lead, &cwd, "whoami").await.starts_with("session=sess-1"));
    let server = world.agents.running(&lead).expect("lead session").connection.clone();

    let search = mixdog_acp::search::AgentWebSearch::new(world.agents.clone());
    let request = whoami_search("acp-antigravity".into());
    let reply = within("search-only session", search.search(request, &CancellationToken::new())).await.expect("search reply");
    assert!(!reply.answer.is_empty(), "{reply:?}");

    let again =
        within("the lead after the search", world.prompt_in(&lead, &cwd, &Surface::default(), "whoami", Some("sess-1"), CancellationToken::new())).await;
    assert!(completed_text(&again).starts_with("session=sess-1 "), "{again:?}");
    assert_eq!(world.agents.running(&lead).expect("the lead").connection.handle(), server.handle(), "the lead is neither ended nor moved");
    assert_eq!((world.logged("start acp"), world.logged("session/resume sess-1")), (1, 0), "{:?}", world.log());

    world.agents.release(&lead);
    within("the server's exit once the lead left", server.exited().cancelled()).await;
}

/// Changing rules on a `!closes` shared server retires the old server instead of pinning the replaced session's helper
/// process across the reopen.
#[tokio::test]
async fn rules_change_on_no_close_shared_server_retires_old_server_instead_of_pinning_replaced_session() {
    let world = World::official_shared(&[]);
    let surface1 = Surface::default();
    let end1 = within(
        "first rules turn",
        world.serve_with(
            &surface1,
            json!({ "role": "user", "content": "whoami" }),
            None,
            Some("RULES-V1"),
            "default",
            CancellationToken::new(),
            Turns::default(),
        ),
    )
    .await;
    assert!(completed_text(&end1).contains("append=RULES-V1"), "{end1:?}");
    let server1 = world.agents.running(&thread()).expect("server1 session").connection.clone();

    let surface2 = Surface::default();
    let end2 = within(
        "changed rules turn",
        world.serve_with(
            &surface2,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-1")),
            Some("RULES-V2"),
            "default",
            CancellationToken::new(),
            Turns::default(),
        ),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains("resumed=false") && text2.contains("append=RULES-V2"), "{text2}");
    within("old server retired on rules change", server1.exited().cancelled()).await;
    assert_ne!(world.agents.running(&thread()).expect("server2 session").connection.handle(), server1.handle());
    assert_eq!(world.logged("start acp"), 2, "{:?}", world.log());
}

/// An agent that is not idle keeps running when its thread lets go of its process while keeping it.
#[tokio::test]
async fn an_agent_that_is_not_idle_keeps_running_when_it_is_let_go_of() {
    let world = World::official(&[]);
    // The official server replies only to a prompt: the call it keeps running past the turn is never told ended.
    within("the turn", world.prompt(&thread(), &Surface::default(), "background", None, CancellationToken::new())).await;
    let busy = world.agents.running(&thread()).expect("the session with its call running in the agent's background");
    world.agents.release_idle(&thread());
    assert!(world.agents.running(&thread()).is_some_and(|running| Arc::ptr_eq(&running, &busy)), "an agent that is not idle stays");
    assert!(!busy.gone().is_cancelled());
}

/// Reads every `<stem>.pid` (`<server_pid>:<helper_pid>`) record written by fake servers into `pid_dir`.
#[allow(clippy::disallowed_methods, reason = "test reads fake server helper PID files")]
fn recorded_server_trees(pid_dir: &std::path::Path) -> Vec<(TrackedProc, TrackedProc)> {
    let Ok(entries) = std::fs::read_dir(pid_dir) else { return Vec::new() };
    let mut trees = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("pid") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Some((server, child)) = text.trim().split_once(':')
            && let (Ok(server), Ok(child)) = (server.parse::<u32>(), child.parse::<u32>())
        {
            trees.push((
                TrackedProc { pid: server, lock: pid_dir.join(format!("{stem}.server.lock")) },
                TrackedProc { pid: child, lock: pid_dir.join(format!("{stem}.helper.lock")) },
            ));
        }
    }
    trees.sort_unstable();
    trees
}

/// Counts live `(server, helper)` trees among `trees` by probing each process's OS file lock.
fn live_tree_count(trees: &[(TrackedProc, TrackedProc)]) -> usize {
    trees.iter().filter(|(server, child)| process_alive(server) || process_alive(child)).count()
}

/// Waits until both `server` and its `helper` child have released their OS file locks.
async fn wait_tree_reaped(label: &str, tree: impl std::borrow::Borrow<(TrackedProc, TrackedProc)>) {
    let (server, helper) = tree.borrow();
    within(label, async {
        while process_alive(server) || process_alive(helper) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

/// Official Antigravity (`PerSessionServer`) gives each live session its own server process tree (reaping server,
/// helper child, and private unpack temp dir on discard), tracking live sessions rather than sessions ever opened,
/// while closable shared agents (`ProcessScope::Shared`) keep shared hosting.
#[tokio::test]
async fn per_session_server_gives_each_live_session_its_own_reaped_process_tree_while_shared_keeps_sharing() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let (a, b, c) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"), ThreadId::from("sess_c"));
    let (in_a, in_b, in_c) = (world.folder("a"), world.folder("b"), world.folder("c"));

    // Two concurrent turns on two sessions each start their own server tree and finish without interfering.
    let (ans_a, ans_b) = within("concurrent turns", async { tokio::join!(world.answer_in(&a, &in_a, "whoami"), world.answer_in(&b, &in_b, "whoami")) }).await;
    assert!(ans_a.starts_with("session=sess-1 "), "{ans_a}");
    assert!(ans_b.starts_with("session=sess-1 "), "{ans_b}");
    let conn_a = world.agents.running(&a).expect("a's session").connection.clone();
    let conn_b = world.agents.running(&b).expect("b's session").connection.clone();
    assert_ne!(conn_a.handle(), conn_b.handle(), "each live session owns a distinct server process");

    let trees_ab = recorded_server_trees(pid_dir.path());
    assert_eq!(trees_ab.len(), 2, "two server+helper trees spawned: {trees_ab:?}");
    assert_eq!(live_tree_count(&trees_ab), 2, "both trees are alive while both sessions are live: {trees_ab:?}");
    assert_eq!(world.server_temps().into_iter().filter(|temp| exists(temp)).count(), 2);

    // Releasing A reaps A's server, helper child, and unpack temp dir while B stays alive on its own tree.
    world.agents.release(&a);
    within("A's server exits", conn_a.exited().cancelled()).await;
    assert_eq!(world.exit_of(conn_a.handle()), Some(CLOSED), "dedicated server closes via stdin EOF");
    within("A's tree reaped", async {
        while live_tree_count(&trees_ab) != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let tree_b = trees_ab.iter().find(|(srv, child)| process_alive(srv) && process_alive(child)).expect("B's tree stays alive").clone();
    assert_eq!(world.server_temps().into_iter().filter(|temp| exists(temp)).count(), 1);
    assert!(world.answer_in(&b, &in_b, "whoami").await.starts_with("session=sess-1 "));
    assert_eq!(world.agents.running(&b).expect("b's session").connection.handle(), conn_b.handle());

    // Opening C brings live trees back to 2 (tracking live sessions, never total sessions ever opened = 3).
    assert!(world.answer_in(&c, &in_c, "whoami").await.starts_with("session=sess-1 "));
    let conn_c = world.agents.running(&c).expect("c's session").connection.clone();
    let trees_abc = recorded_server_trees(pid_dir.path());
    assert_eq!(trees_abc.len(), 3, "three trees opened across lifetime: {trees_abc:?}");
    assert_eq!(live_tree_count(&trees_abc), 2, "only two trees live (B and C): {trees_abc:?}");
    assert!(process_alive(&tree_b.0) && process_alive(&tree_b.1), "B's tree untouched by C");

    // Releasing B and C leaves zero live server/helper processes and zero temp dirs.
    world.agents.release(&b);
    world.agents.release(&c);
    within("B and C exit", async {
        conn_b.exited().cancelled().await;
        conn_c.exited().cancelled().await;
    })
    .await;
    for tree in trees_abc {
        assert!(!process_alive(&tree.0) && !process_alive(&tree.1), "tree must already be reaped when exit completes: {tree:?}");
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));

    // Closable shared-scope agents keep hosting multiple live sessions on one shared server tree.
    let shared_pids = tempfile::tempdir().expect("shared pid dir");
    let shared_pids_str = shared_pids.path().to_string_lossy().into_owned();
    let shared = World::official_shared(&[("FAKE_AGENT_CHILD_PID_DIR", &shared_pids_str)]);
    assert!(shared.answer_in(&a, &shared.folder("sa"), "whoami").await.starts_with("session=sess-1 "));
    assert!(shared.answer_in(&b, &shared.folder("sb"), "whoami").await.starts_with("session=sess-2 "));
    assert_eq!(
        shared.agents.running(&a).expect("shared a").connection.handle(),
        shared.agents.running(&b).expect("shared b").connection.handle(),
        "shared preset keeps one server process tree across live sessions"
    );
    let shared_trees = recorded_server_trees(shared_pids.path());
    assert_eq!(shared_trees.len(), 1, "shared preset spawns one server tree: {shared_trees:?}");
    within("shared shutdown", shared.agents.shutdown()).await;
    assert!(!process_alive(&shared_trees[0].0) && !process_alive(&shared_trees[0].1), "shared tree must already be reaped when shutdown returns");
}

/// Mid-turn compaction on `PerSessionServer` replaces the compacting session with a new server process tree and a
/// fresh session id while reaping its old tree, and never moves an unrelated sibling session.
#[tokio::test]
async fn per_session_server_compaction_replaces_tree_with_fresh_id_without_moving_sibling() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let (world, tools) =
        handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str), ("FAKE_AGENT_UNIQUE_SESSION_ID", "1")]));
    let sibling = ThreadId::from("sess_sibling");
    let in_sibling = world.folder("sibling");

    // Sibling starts first and owns its own server tree.
    let sibling_whoami = world.answer_in(&sibling, &in_sibling, "whoami").await;
    let sibling_session = world.agents.running(&sibling).expect("sibling session");
    let sibling_id = sibling_session.session_id.clone();
    let sibling_conn = sibling_session.connection.clone();
    assert!(sibling_whoami.starts_with(&format!("session={sibling_id} ")), "{sibling_whoami}");
    let sibling_trees = recorded_server_trees(pid_dir.path());
    assert_eq!(sibling_trees.len(), 1);
    let sibling_tree = sibling_trees[0].clone();
    assert!(process_alive(&sibling_tree.0) && process_alive(&sibling_tree.1));

    // Main thread starts on its own server tree and session id before compacting.
    let before_surface = Surface::default();
    let before_turns = Turns { calls: Some(tools.calls(&before_surface)), ..Turns::default() };
    let before_end = world.ask(&before_surface, "whoami", before_turns).await;
    let before_session = world.agents.running(&thread()).expect("main session before compaction");
    let before_id = before_session.session_id.clone();
    assert!(completed_text(&before_end).starts_with(&format!("session={before_id} ")), "{before_end:?}");
    assert_ne!(before_id, sibling_id);
    let before_stored = recorded(&before_surface);
    assert_eq!(before_stored.session_id, before_id);

    // Main thread compacts mid-turn on that same session: old main tree is reaped, fresh tree + distinct fresh id completes the turn.
    let surface = Surface::default();
    let turns = Turns { summary: Some(Ok("PER_SESSION_COMPACT_SUMMARY")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
    let end = within(
        "mid-turn compaction",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }),
            Some(before_stored),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns,
        ),
    )
    .await;
    let text = completed_text(&end);
    assert!(text.contains("resumed=false") && text.contains("PER_SESSION_COMPACT_SUMMARY"), "{text}");
    let after_session = world.agents.running(&thread()).expect("main session after compaction");
    let after_id = after_session.session_id.clone();
    assert_ne!(after_id, before_id, "compaction must open a fresh session id different from pre-compaction id");
    assert_ne!(after_id, sibling_id, "compaction session id must remain distinct from sibling");
    assert_eq!(recorded(&surface).session_id, after_id);

    let all_trees = recorded_server_trees(pid_dir.path());
    assert_eq!(all_trees.len(), 3, "sibling tree + old main tree + replacement main tree: {all_trees:?}");
    let main_trees: Vec<_> = all_trees.into_iter().filter(|tree| *tree != sibling_tree).collect();
    assert_eq!(main_trees.len(), 2);
    within("old main tree reaped", async {
        while live_tree_count(&main_trees) != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert_eq!(world.server_temps().into_iter().filter(|temp| exists(temp)).count(), 2, "only sibling + replacement temp dirs survive");

    // Unrelated sibling never moved and continues on its original server process tree and session id.
    assert!(process_alive(&sibling_tree.0) && process_alive(&sibling_tree.1), "sibling tree stayed untouched");
    assert!(world.answer_in(&sibling, &in_sibling, "whoami").await.starts_with(&format!("session={sibling_id} ")));
    assert_eq!(world.agents.running(&sibling).expect("sibling still running").connection.handle(), sibling_conn.handle());
    assert_eq!(world.agents.running(&sibling).expect("sibling still running").session_id, sibling_id);

    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("tree reaped at shutdown", tree).await;
    }
}

/// Regression: during mid-turn compaction on `PerSessionServer`, the old session and its server process tree must stay
/// alive until the summary is saved (`compact_mid_turn` returns), and only then is the old tree reaped and replaced by
/// a single fresh tree with a fresh session id (never two concurrent trees for the thread, and `commit_final` once).
#[tokio::test]
async fn mid_turn_compaction_saves_summary_before_replacing_per_session_server_tree() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let (world, tools) =
        handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str), ("FAKE_AGENT_UNIQUE_SESSION_ID", "1")]));

    // Start the initial session and record its id and process tree.
    let before_surface = Surface::default();
    let before_end = world.ask(&before_surface, "whoami", Turns { calls: Some(tools.calls(&before_surface)), ..Turns::default() }).await;
    let before_session = world.agents.running(&thread()).expect("initial session");
    let before_id = before_session.session_id.clone();
    assert!(completed_text(&before_end).starts_with(&format!("session={before_id} ")), "{before_end:?}");
    let before_stored = recorded(&before_surface);
    let trees_before = recorded_server_trees(pid_dir.path());
    assert_eq!(trees_before.len(), 1);
    let old_tree = trees_before[0].clone();

    // Observe the live session and server trees from inside `compact_mid_turn` (while summary is being saved).
    let agents_during = world.agents.clone();
    let pid_dir_during = pid_dir.path().to_path_buf();
    let observed_during: Arc<Mutex<Option<(Option<String>, usize, bool)>>> = Arc::new(Mutex::new(None));
    let observed_during_ref = observed_during.clone();
    let on_summary: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let running_id = agents_during.running(&thread()).map(|s| s.session_id.clone());
        let trees = recorded_server_trees(&pid_dir_during);
        let old_alive = process_alive(&old_tree.0) && process_alive(&old_tree.1);
        *observed_during_ref.lock().unwrap() = Some((running_id, trees.len(), old_alive));
    });

    // 260,000 tokens crosses the 256,000 capped window trigger.
    let surface = Surface::default();
    let turns = Turns {
        summary: Some(Ok("SAVED_FIRST_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        on_summary: Some(on_summary),
        ..Turns::default()
    };
    let end = within(
        "mid-turn compaction at window trigger",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "midcompact 260000 1048576 read shell" }),
            Some(before_stored),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns,
        ),
    )
    .await;
    let text = completed_text(&end);
    assert!(text.contains("resumed=false") && text.contains("SAVED_FIRST_SUMMARY"), "{text}");
    assert_eq!(
        *observed_during.lock().unwrap(),
        Some((Some(before_id.clone()), 1, true)),
        "old session and its server tree must stay live with no replacement started until the summary is saved"
    );

    let after_session = world.agents.running(&thread()).expect("replacement session");
    assert_ne!(after_session.session_id, before_id, "replacement must open a fresh session id");
    assert_eq!(recorded(&surface).session_id, after_session.session_id);
    assert_eq!(surface.0.final_commits.lock().unwrap().len(), 1, "final reply must be saved exactly once");

    let all_trees = recorded_server_trees(pid_dir.path());
    assert_eq!(all_trees.len(), 2, "old tree + replacement tree: {all_trees:?}");
    within("old tree reaped after replacement", async {
        while live_tree_count(&all_trees) != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("tree reaped at shutdown", tree).await;
    }
}

/// Regression: when mid-turn compaction fails on every route, the old `PerSessionServer` session and tree stay alive,
/// the failure is visible, the turn continues on the old session without a repeat compaction storm despite further
/// high `usage_update`s and tool calls, and the next turn compacts normally at the configured trigger (256,000).
#[tokio::test]
async fn mid_turn_compaction_failure_keeps_per_session_server_tree_and_continues_without_storm() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let (world, tools) = handing_in(World::official(&[
        ("FAKE_AGENT_RECOMPACT", "260000 1048576"),
        ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str),
        ("FAKE_AGENT_UNIQUE_SESSION_ID", "1"),
    ]));

    // Start the session before the turn that fails compaction.
    let init_surface = Surface::default();
    let init_end = world.ask(&init_surface, "whoami", Turns { calls: Some(tools.calls(&init_surface)), ..Turns::default() }).await;
    let init_session = world.agents.running(&thread()).expect("initial session");
    let init_id = init_session.session_id.clone();
    let init_conn = init_session.connection.clone();
    assert!(completed_text(&init_end).starts_with(&format!("session={init_id} ")), "{init_end:?}");
    let stored = recorded(&init_surface);
    let tree1 = recorded_server_trees(pid_dir.path())[0].clone();

    // Turn 1: crosses 256,000 trigger, every summary route fails; continuation emits 260,000 again
    // and runs `shell`, which must succeed on the same session with zero repeat compaction attempts.
    let surface1 = Surface::default();
    surface1.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let mid_compacts1 = Arc::new(AtomicUsize::new(0));
    let turns1 = Turns {
        mid_turn_summary: Some(Err("all summary routes failed")),
        calls: Some(tools.calls(&surface1)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts1.clone()),
        ..Turns::default()
    };
    let end1 = within(
        "turn continuing after failed mid-turn compaction",
        world.serve_with(
            &surface1,
            json!({ "role": "user", "content": "midcompact 260000 1048576 read shell" }),
            Some(stored.clone()),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns1,
        ),
    )
    .await;
    let text1 = completed_text(&end1);
    assert!(text1.contains(&format!("session={init_id}")) && text1.contains("continued-after-guard"), "turn must finish on old session: {text1}");
    assert_eq!(mid_compacts1.load(Ordering::SeqCst), 1, "failed mid-turn compaction must not storm on subsequent usage/tool updates");
    assert!(
        surface1.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Failed))),
        "CompactStatus::Failed must be emitted: {:?}",
        surface1.events()
    );
    assert!(
        surface1
            .coded_notices()
            .iter()
            .any(|(_, payload)| { payload.code == "acp-mid-turn-summary-failed" && payload.detail.as_deref() == Some("all summary routes failed") }),
        "failure reason must be carried in coded warning notice detail: {:?}",
        surface1.coded_notices()
    );
    assert_eq!(surface1.0.final_commits.lock().unwrap().len(), 1, "final reply must be saved exactly once");

    let kept_session = world.agents.running(&thread()).expect("old session still running");
    assert_eq!(kept_session.session_id, init_id, "same session id kept");
    assert_eq!(kept_session.connection.handle(), init_conn.handle(), "same server connection kept");
    assert_eq!(recorded_server_trees(pid_dir.path()), vec![tree1.clone()], "no replacement tree started on compaction failure");
    assert!(process_alive(&tree1.0) && process_alive(&tree1.1), "original server tree stayed alive");

    // Turn 2: next turn follows the normal pre-turn schedule at the 256,000 trigger and succeeds.
    let surface2 = Surface::default();
    let turns2 = Turns {
        summary: Some(Ok("NEXT_TURN_SUMMARY")),
        auto_compact: true,
        last_context_tokens: Some(260_000),
        context_window: Some(1_048_576),
        ..Turns::default()
    };
    let end2 = within(
        "next turn pre-turn compaction at window trigger",
        world.serve_with(&surface2, json!({ "role": "user", "content": "whoami" }), Some(stored), Some("RULES"), "default", CancellationToken::new(), turns2),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains("resumed=false") && text2.contains("NEXT_TURN_SUMMARY"), "{text2}");
    let after_session = world.agents.running(&thread()).expect("fresh session after next turn compaction");
    assert_ne!(after_session.session_id, init_id, "next turn compaction replaces the old session with a fresh id");
    assert_eq!(surface2.0.final_commits.lock().unwrap().len(), 1, "turn 2 final reply saved once");

    let all_trees = recorded_server_trees(pid_dir.path());
    assert_eq!(all_trees.len(), 2, "old tree replaced by one fresh tree: {all_trees:?}");
    within("old tree reaped after next-turn compaction", async {
        while live_tree_count(&all_trees) != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("tree reaped at shutdown", tree).await;
    }
}

/// Regression: when pre-turn compaction fails in `begin()`, the turn keeps the old session and does not immediately
/// fire mid-turn compaction on the very first high `usage_update` of the same turn.
#[tokio::test]
async fn pre_turn_compaction_failure_does_not_immediately_storm_mid_turn() {
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_UNIQUE_SESSION_ID", "1")]));

    // Start initial session.
    let init_surface = Surface::default();
    let init_end = world.ask(&init_surface, "whoami", Turns { calls: Some(tools.calls(&init_surface)), ..Turns::default() }).await;
    let init_id = world.agents.running(&thread()).expect("initial session").session_id.clone();
    assert!(completed_text(&init_end).starts_with(&format!("session={init_id} ")), "{init_end:?}");
    let stored = recorded(&init_surface);

    // Pre-turn compaction fails at 260,000 >= 256,000; agent then reports 260,000 mid-turn and calls tools.
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Err("every route refused")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        last_context_tokens: Some(260_000),
        context_window: Some(1_048_576),
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };
    let end = within(
        "turn after failed pre-turn compaction",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "midcompact 260000 1048576 read shell" }),
            Some(stored),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns,
        ),
    )
    .await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "turn must complete on the kept session: {end:?}");
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "mid-turn compaction must not fire right after pre-turn compaction failed");
    assert_eq!(world.logged("start acp"), 1, "original server tree must stay running");
    assert_eq!(world.agents.running(&thread()).expect("same session still running").session_id, init_id);
    assert!(
        surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Failed))),
        "CompactStatus::Failed emitted for pre-turn failure: {:?}",
        surface.events()
    );

    // Same when pre-turn `compact()` returns `Ok(None)` (nothing to compact): must also suppress immediate mid-turn storm.
    let (world_none, tools_none) = handing_in(World::official(&[("FAKE_AGENT_UNIQUE_SESSION_ID", "1")]));
    let init_surface_none = Surface::default();
    let init_end_none = world_none.ask(&init_surface_none, "whoami", Turns { calls: Some(tools_none.calls(&init_surface_none)), ..Turns::default() }).await;
    let init_id_none = world_none.agents.running(&thread()).expect("initial session").session_id.clone();
    assert!(completed_text(&init_end_none).starts_with(&format!("session={init_id_none} ")), "{init_end_none:?}");
    let stored_none = recorded(&init_surface_none);

    let surface_none = Surface::default();
    surface_none.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let mid_compacts_none = Arc::new(AtomicUsize::new(0));
    let turns_none = Turns {
        summary: None,
        calls: Some(tools_none.calls(&surface_none)),
        auto_compact: true,
        last_context_tokens: Some(260_000),
        context_window: Some(1_048_576),
        mid_turn_compacts: Some(mid_compacts_none.clone()),
        ..Turns::default()
    };
    let end_none = within(
        "turn after pre-turn Ok(None) compaction",
        world_none.serve_with(
            &surface_none,
            json!({ "role": "user", "content": "midcompact 260000 1048576 read shell" }),
            Some(stored_none),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns_none,
        ),
    )
    .await;
    assert!(matches!(end_none, TurnEnd::Completed { .. }), "turn must complete on the kept session: {end_none:?}");
    assert_eq!(mid_compacts_none.load(Ordering::SeqCst), 0, "mid-turn compaction must not storm after pre-turn Ok(None)");
    assert_eq!(world_none.logged("start acp"), 1, "original server tree must stay running");
    assert_eq!(world_none.agents.running(&thread()).expect("same session still running").session_id, init_id_none);
}

/// Regression: when a completed Mixdog tool result crosses the mid-turn trigger and is withheld with a compaction
/// refusal, a subsequent compaction failure delivers that withheld tool result to the continuing agent on the same
/// session so it can proceed without losing or repeating the completed tool call.
#[tokio::test]
async fn mid_turn_compaction_failure_delivers_withheld_tool_result_to_continuing_session() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        mid_turn_summary: Some(Err("all summary routes failed")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    // 255,999 is 1 token under the 256,000 trigger; `slow`'s answer crosses 256,000 and is withheld.
    let release = async {
        surface.until_context(255_999).await;
        tools.release.add_permits(1);
    };
    let (end, ()) = tokio::join!(world.ask(&surface, "inflightcompact 255999 1048576 slow", turns), release);

    let text = completed_text(&end);
    assert!(text.contains("session=sess-1"), "turn must continue on the original session: {text}");
    assert!(text.contains("Completed tool result (slow)"), "continuation prompt must identify the withheld tool: {text}");
    assert!(text.contains("slow ended with"), "continuation prompt must carry the withheld tool's actual output: {text}");
    assert_eq!(world.logged("start acp"), 1, "failed compaction must not replace the server tree: {:?}", world.log());
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction must run once and not storm");
    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec![SLOW.to_owned()], "completed tool must not be re-run");
    assert_eq!(surface.0.final_commits.lock().unwrap().len(), 1, "final reply must be saved once");
    assert!(surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Failed))), "CompactStatus::Failed emitted: {:?}", surface.events());
    assert!(
        surface
            .coded_notices()
            .iter()
            .any(|(_, payload)| { payload.code == "acp-mid-turn-summary-failed" && payload.detail.as_deref() == Some("all summary routes failed") }),
        "coded warning notice emitted: {:?}",
        surface.coded_notices()
    );
}

/// Regression: a pre-turn compaction rollover in `begin()` initializes `after_rollover = true` in `serve_with_refusal`,
/// so if the fresh post-rollover session's first live `usage_update` is already at or over the trigger, mid-turn
/// rollover is disabled for the remainder of the turn instead of immediately rolling over a second time.
#[tokio::test]
async fn pre_turn_rollover_sets_after_rollover_guard_on_first_live_usage() {
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_UNIQUE_SESSION_ID", "1")]));

    // Start initial session.
    let init_surface = Surface::default();
    let init_end = world.ask(&init_surface, "whoami", Turns { calls: Some(tools.calls(&init_surface)), ..Turns::default() }).await;
    let init_id = world.agents.running(&thread()).expect("initial session").session_id.clone();
    assert!(completed_text(&init_end).starts_with(&format!("session={init_id} ")), "{init_end:?}");
    let stored = recorded(&init_surface);

    // Pre-turn compaction rolls over to a fresh session; the fresh session's very first live usage_update is already
    // 260,000 >= 256,000, so `after_rollover` must disable mid-turn rollover rather than rolling over again.
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("PRE_TURN_ROLLOVER_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        last_context_tokens: Some(260_000),
        context_window: Some(1_048_576),
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };
    let end = within(
        "turn after pre-turn rollover with high first usage",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "midcompact 260000 1048576 read shell" }),
            Some(stored),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns,
        ),
    )
    .await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "fresh pre-turn rollover session must finish normally: {end:?}");
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "after_rollover must suppress mid-turn rollover when first live usage is already >= trigger");
    assert_eq!(world.logged("start acp"), 2, "only the pre-turn rollover should open a fresh server tree: {:?}", world.log());
    let after_id = world.agents.running(&thread()).expect("fresh session running").session_id.clone();
    assert_ne!(after_id, init_id, "pre-turn rollover opened a fresh session id");
    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec!["read".to_owned(), "shell".to_owned()], "both tool rounds must complete without mid-turn cancellation");
}

/// An idle `PerSessionServer` session released via `release_idle` reaps its tree, then resumes its own session id on a
/// new tree keeping session grants and carried state; when resume fails, it runs one summary handover and opens fresh.
#[tokio::test]
async fn per_session_server_idle_resume_keeps_id_grants_and_carried_state_and_failed_resume_hands_over_once() {
    // 1. Successful idle resume preserves session id, permission grants, and carried attached-file state.
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let surface1 = Surface::default();
    surface1.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true, "remember": "session" })));
    let end1 =
        within("first permission turn", world.serve(&surface1, json!({ "role": "user", "content": "permission" }), None, "default", CancellationToken::new()))
            .await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    assert_eq!(surface1.0.asks.lock().unwrap().len(), 1, "first turn asked user once");

    let session1 = world.agents.running(&thread()).expect("session1");
    session1.keep_call("shell".into(), json!({ "command": "build" }), "task-42".into());
    let conn1 = session1.connection.clone();
    let tree1 = recorded_server_trees(pid_dir.path())[0].clone();
    assert!(process_alive(&tree1.0) && process_alive(&tree1.1));

    // Idle release reaps tree1 completely.
    world.agents.release_idle(&thread());
    within("tree1 exits on idle release", conn1.exited().cancelled()).await;
    wait_tree_reaped("tree1 reaped on idle release", tree1).await;
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));

    // Next turn resumes `sess-1` on a new server tree with grants and carried state intact.
    let surface2 = Surface::default();
    let end2 = within(
        "resumed permission turn",
        world.serve(&surface2, json!({ "role": "user", "content": "permission" }), Some("sess-1"), "default", CancellationToken::new()),
    )
    .await;
    assert!(matches!(end2, TurnEnd::Completed { .. }), "{end2:?}");
    assert_eq!(surface2.0.asks.lock().unwrap().len(), 0, "session grant survived idle resume without re-asking");
    let session2 = world.agents.running(&thread()).expect("session2");
    assert_ne!(session2.connection.handle(), conn1.handle(), "resumed on a fresh server tree");
    assert_eq!(session2.session_id, "sess-1", "resumed its own session id");
    assert_eq!(world.logged("session/resume sess-1"), 1, "{:?}", world.log());
    assert_eq!(session2.kept_call("shell", &json!({ "command": "build" }), |_| true).as_deref(), Some("task-42"), "carried state survived idle resume");
    assert!(world.answer_in(&thread(), &world.cwd(), "whoami").await.starts_with("session=sess-1 resumed=true"));
    let trees_after = recorded_server_trees(pid_dir.path());
    assert_eq!(trees_after.len(), 2);
    assert_eq!(live_tree_count(&trees_after), 1);
    within("resume world shutdown", world.agents.shutdown()).await;
    for tree in trees_after {
        wait_tree_reaped("resume tree reaped", tree).await;
    }

    // 2. Failed resume gets exactly one summary handover and opens a fresh id; the turn after does not summarize again.
    let fail_pids = tempfile::tempdir().expect("fail pid dir");
    let fail_pids_str = fail_pids.path().to_string_lossy().into_owned();
    let forgetting = World::official(&[("FAKE_AGENT_FORGETS", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &fail_pids_str)]);
    let first = within(
        "first forgetting turn",
        forgetting.serve(&Surface::default(), json!({ "role": "user", "content": "whoami" }), None, "default", CancellationToken::new()),
    )
    .await;
    assert!(completed_text(&first).starts_with("session=sess-1 resumed=false"), "{first:?}");
    let old_conn = forgetting.agents.running(&thread()).expect("old session").connection.clone();
    let old_tree = recorded_server_trees(fail_pids.path())[0].clone();
    forgetting.agents.release_idle(&thread());
    within("old tree exits", old_conn.exited().cancelled()).await;
    wait_tree_reaped("old tree reaped", old_tree).await;

    let summaries = Arc::new(AtomicUsize::new(0));
    let turns_resume = Turns { summary: Some(Ok("## User\nprior context")), hand_over_calls: Some(summaries.clone()), ..Turns::default() };
    let surface_fail = Surface::default();
    let resumed = within(
        "failed resume handover",
        forgetting.serve_with(
            &surface_fail,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-1")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns_resume,
        ),
    )
    .await;
    let said = completed_text(&resumed);
    assert!(said.starts_with("session=sess-2 resumed=false") && said.contains("## User\nprior context"), "{resumed:?}");
    assert_eq!(summaries.load(Ordering::SeqCst), 1, "failed resume runs one summary handover");
    let rec = recorded(&surface_fail);
    assert_eq!(rec.session_id, "sess-2");

    // Follow-up turn on the newly opened session does not summarize a second time.
    let turns_next = Turns { summary: Some(Ok("## User\nshould not run")), hand_over_calls: Some(summaries.clone()), ..Turns::default() };
    let next = within(
        "post-handover turn",
        forgetting.serve_with(
            &Surface::default(),
            json!({ "role": "user", "content": "whoami" }),
            Some(rec),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns_next,
        ),
    )
    .await;
    assert!(completed_text(&next).starts_with("session=sess-2 "), "{next:?}");
    assert_eq!(summaries.load(Ordering::SeqCst), 1, "no second handover on the fresh session");
    within("forgetting shutdown", forgetting.agents.shutdown()).await;
    for tree in recorded_server_trees(fail_pids.path()) {
        wait_tree_reaped("forgetting tree reaped", tree).await;
    }
}

/// `release_idle_loaded` skips a session with a live pending approval, reaps the full process tree once idle for both
/// built-in ACP presets (`PerSessionServer` and `PerSession`), and resumes transparently keeping grants and carried state.
#[tokio::test]
async fn release_idle_loaded_preserves_pending_approval_reaps_both_builtin_presets_and_resumes_transparently() {
    // 1. `antigravity` (`PerSessionServer`): pending approval blocks loaded idle reap; once settled, reap kills the
    // whole server+helper tree and the next prompt resumes `sess-1` with grants and carried state intact.
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let official = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let (answer_tx, answer_rx) = tokio::sync::oneshot::channel();
    let surface1 = Surface::default();
    *surface1.0.approve_gate.lock().unwrap() = Some(answer_rx);
    let turn1 = official.serve(&surface1, json!({ "role": "user", "content": "permission" }), None, "default", CancellationToken::new());
    tokio::pin!(turn1);
    within("approval arrives", async {
        loop {
            let notified = surface1.0.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !surface1.0.asks.lock().unwrap().is_empty() {
                break;
            }
            tokio::select! {
                _ = &mut notified => {}
                end = &mut turn1 => panic!("turn ended before approval arrived: {end:?}"),
            }
        }
    })
    .await;

    // While waiting on the user's approval, loaded idle reap does not interrupt the live session: it is let go of, and
    // the end of the turn ends it, with nothing asking again.
    assert!(official.agents.release_idle_loaded(&thread()), "the release of the busy session is left to the end of its turn");
    let live = official.agents.running(&thread()).expect("session stays running during approval");
    assert!(!live.gone().is_cancelled());
    live.keep_call("shell".into(), json!({ "command": "check" }), "task-9".into());
    let conn1 = live.connection.clone();
    let tree1 = recorded_server_trees(pid_dir.path())[0].clone();
    assert!(process_alive(&tree1.0) && process_alive(&tree1.1));

    answer_tx.send(decided(json!({ "approved": true, "remember": "session" }))).expect("answer approval");
    let end1 = within("turn1 finishes after approval", turn1).await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    within("tree1 exits once the turn is over", conn1.exited().cancelled()).await;
    assert!(official.agents.running(&thread()).is_none());
    wait_tree_reaped("tree1 reaped on loaded idle release", tree1).await;

    // Next prompt transparently spawns a fresh tree and resumes `sess-1` with remembered grants and carried state.
    let surface2 = Surface::default();
    let end2 = within(
        "resumed official turn",
        official.serve(&surface2, json!({ "role": "user", "content": "permission" }), Some("sess-1"), "default", CancellationToken::new()),
    )
    .await;
    assert!(matches!(end2, TurnEnd::Completed { .. }), "{end2:?}");
    assert_eq!(surface2.0.asks.lock().unwrap().len(), 0, "session grant survived loaded idle reap");
    let resumed = official.agents.running(&thread()).expect("resumed official session");
    assert_ne!(resumed.connection.handle(), conn1.handle());
    assert_eq!(resumed.session_id, "sess-1");
    assert_eq!(official.logged("session/resume sess-1"), 1, "{:?}", official.log());
    assert_eq!(resumed.kept_call("shell", &json!({ "command": "check" }), |_| true).as_deref(), Some("task-9"));
    within("official shutdown", official.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("official tree reaped", tree).await;
    }

    // 2. `antigravity-cli` (`PerSession`): loaded idle reap kills the agent and its child process, and the next prompt
    // resumes `sess-1` keeping session grants and carried state.
    let cli_pid_dir = tempfile::tempdir().expect("cli pid dir");
    let cli_pid_file = cli_pid_dir.path().join("child.pid");
    let cli = World::new(&[("FAKE_AGENT_CHILD_PID_FILE", &cli_pid_file.to_string_lossy())]);
    let cli_s1 = Surface::default();
    cli_s1.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true, "remember": "session" })));
    let cli_end1 =
        within("cli permission turn", cli.serve(&cli_s1, json!({ "role": "user", "content": "permission" }), None, "default", CancellationToken::new())).await;
    assert!(matches!(cli_end1, TurnEnd::Completed { .. }), "{cli_end1:?}");
    let cli_live = cli.agents.running(&thread()).expect("cli session");
    cli_live.keep_call("shell".into(), json!({ "command": "lint" }), "task-11".into());
    let cli_conn1 = cli_live.connection.clone();
    #[allow(clippy::disallowed_methods, reason = "test reads fake agent child PID file")]
    let cli_child_pid: u32 = std::fs::read_to_string(&cli_pid_file).expect("cli child pid").trim().parse().expect("pid");
    let cli_child = TrackedProc { pid: cli_child_pid, lock: std::path::PathBuf::from(format!("{}.lock", cli_pid_file.display())) };
    assert!(process_alive(&cli_child));

    assert!(cli.agents.release_idle_loaded(&thread()), "idle PerSession session is released");
    assert!(cli.agents.running(&thread()).is_none());
    within("cli conn1 exits", cli_conn1.exited().cancelled()).await;
    within("cli child reaped", async {
        while process_alive(&cli_child) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    let cli_s2 = Surface::default();
    let cli_end2 =
        within("resumed cli turn", cli.serve(&cli_s2, json!({ "role": "user", "content": "permission" }), Some("sess-1"), "default", CancellationToken::new()))
            .await;
    assert!(matches!(cli_end2, TurnEnd::Completed { .. }), "{cli_end2:?}");
    assert_eq!(cli_s2.0.asks.lock().unwrap().len(), 0, "cli session grant survived loaded idle reap");
    let cli_resumed = cli.agents.running(&thread()).expect("resumed cli session");
    assert_ne!(cli_resumed.connection.handle(), cli_conn1.handle());
    assert_eq!(cli_resumed.session_id, "sess-1");
    assert_eq!(cli.logged("session/resume"), 1, "{:?}", cli.log());
    assert_eq!(cli_resumed.kept_call("shell", &json!({ "command": "lint" }), |_| true).as_deref(), Some("task-11"));
    within("cli shutdown", cli.agents.shutdown()).await;
}

/// An agent let go of while busy (its thread unloaded or parked during a turn that waits on the user's approval) keeps
/// running through that turn, is ended with its whole process tree once the turn is over, and the thread's next turn
/// resumes the agent's own session with what the user approved for it.
#[tokio::test]
async fn an_agent_let_go_of_while_busy_is_ended_once_idle_and_its_next_turn_resumes_it() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let (answer_tx, answer_rx) = tokio::sync::oneshot::channel();
    let surface1 = Surface::default();
    *surface1.0.approve_gate.lock().unwrap() = Some(answer_rx);
    let turn1 = world.serve(&surface1, json!({ "role": "user", "content": "permission" }), None, "default", CancellationToken::new());
    tokio::pin!(turn1);
    within("approval arrives", async {
        loop {
            let notified = surface1.0.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !surface1.0.asks.lock().unwrap().is_empty() {
                break;
            }
            tokio::select! {
                _ = &mut notified => {}
                end = &mut turn1 => panic!("turn ended before approval arrived: {end:?}"),
            }
        }
    })
    .await;

    world.agents.release_idle(&thread());
    let live = world.agents.running(&thread()).expect("a session waiting on an approval stays");
    assert!(!live.gone().is_cancelled(), "nothing is ended while the turn waits on the user");
    let conn1 = live.connection.clone();
    let tree1 = recorded_server_trees(pid_dir.path())[0].clone();
    assert!(process_alive(&tree1.0) && process_alive(&tree1.1));

    answer_tx.send(decided(json!({ "approved": true, "remember": "session" }))).expect("answer approval");
    let end1 = within("turn1 finishes after approval", turn1).await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    within("the tree let go of while busy exits once idle", conn1.exited().cancelled()).await;
    wait_tree_reaped("tree1 reaped once idle", tree1).await;
    assert!(world.agents.running(&thread()).is_none());

    let surface2 = Surface::default();
    let end2 =
        within("resumed turn", world.serve(&surface2, json!({ "role": "user", "content": "permission" }), Some("sess-1"), "default", CancellationToken::new()))
            .await;
    assert!(matches!(end2, TurnEnd::Completed { .. }), "{end2:?}");
    assert_eq!(surface2.0.asks.lock().unwrap().len(), 0, "the session's approval survived the release");
    let resumed = world.agents.running(&thread()).expect("resumed session");
    assert_ne!(resumed.connection.handle(), conn1.handle(), "resumed on a new server tree");
    assert_eq!(resumed.session_id, "sess-1", "resumed its own session");
    assert_eq!(world.logged("session/resume sess-1"), 1, "{:?}", world.log());
    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("tree reaped at shutdown", tree).await;
    }
}

/// An abandoned prompt (unanswered cancel) is never reattached while its old host can still run it: the replacement
/// waits for the old server tree (and its helper) to finish exiting before spawning a new tree and fresh session.
#[tokio::test]
async fn per_session_server_abandoned_prompt_never_reattaches_while_old_host_can_run_it() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_SILENT_CANCEL", "1"), ("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    world.agents.set_cancel_close_grace(Duration::from_millis(80));

    // Turn 1 hangs until cancelled, leaving an unanswered cancelled prompt on server 1.
    let first = world.hang_until_stopped(&Surface::default()).await;
    assert_eq!(first, TurnEnd::Interrupted);
    let stuck = world.agents.running(&thread()).expect("stuck session");
    assert!(stuck.holds_cancelled_prompt());
    let server1 = stuck.connection.clone();
    let tree1 = recorded_server_trees(pid_dir.path())[0].clone();
    assert!(process_alive(&tree1.0) && process_alive(&tree1.1));

    // Turn 2 starts: after cancel grace elapses, server 1 enters EOF close and pauses at `held eof`.
    // While server 1 is still alive, no replacement server may start.
    let surface2 = Surface::default();
    let turns = Turns { summary: Some(Ok("ABANDONED_HANDOFF")), ..Turns::default() };
    let next_turn = world.serve_with(
        &surface2,
        json!({ "role": "user", "content": "whoami" }),
        Some(held("sess-1")),
        Some("RULES"),
        "default",
        CancellationToken::new(),
        turns,
    );
    tokio::pin!(next_turn);
    let eof_gate = within("server 1 enters EOF", async {
        tokio::select! {
            end = &mut next_turn => panic!("replacement completed while old host was still alive: {end:?}"),
            (_, gate) = world.events.after("held eof ") => gate,
        }
    })
    .await;
    // Give the replacement task a tick to confirm it stays parked on `await_thread_stops` while old host lives.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(world.logged("start acp"), 1, "no replacement server starts while old host can still run: {:?}", world.log());
    assert!(process_alive(&tree1.0) && process_alive(&tree1.1), "old host tree is still alive at held eof");

    // Once the old host finishes exiting, the replacement spawns a fresh tree and opens a fresh session with handoff.
    drop(eof_gate);
    let end2 = within("replacement turn finishes", &mut next_turn).await;
    let said = completed_text(&end2);
    assert!(said.contains("resumed=false") && said.contains("ABANDONED_HANDOFF"), "{end2:?}");
    assert_eq!(world.logged("session/resume"), 0, "abandoned prompt session id is never resumed: {:?}", world.log());
    assert_eq!(world.logged("start acp"), 2, "{:?}", world.log());
    within("server 1 exited", server1.exited().cancelled()).await;
    wait_tree_reaped("tree1 reaped", tree1).await;
    assert_ne!(world.agents.running(&thread()).expect("new session").connection.handle(), server1.handle());

    // Release server 2 cleanly (releasing its own `held eof` gate).
    let shutdown = world.agents.shutdown();
    let release_eof = async {
        let (_, gate) = world.events.after("held eof ").await;
        drop(gate);
    };
    within("shutdown", async { tokio::join!(shutdown, release_eof) }).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("tree reaped", tree).await;
    }
}

/// Sign-out on `PerSessionServer` gates concurrent opens, sends `logout` once, and awaits every old-account server
/// tree (including helpers and temp dirs) before removing sign-in credentials.
#[tokio::test]
async fn per_session_server_sign_out_gates_opens_logs_out_once_and_awaits_old_trees_before_clearing_credentials() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    assert_eq!(world.checked().await["state"], "ready");

    let (a, b, c) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"), ThreadId::from("sess_c"));
    world.answer_in(&a, &world.folder("a"), "whoami").await;
    world.answer_in(&b, &world.folder("b"), "whoami").await;
    let trees = recorded_server_trees(pid_dir.path());
    assert_eq!(trees.len(), 2);
    assert_eq!(live_tree_count(&trees), 2);
    let settings_file = home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("settings.json");
    assert!(exists(&settings_file) && credential_of(&world).is_some(), "sign-in files exist before sign-out");

    let signing_out = world.agents.sign_out(&world.preset);
    tokio::pin!(signing_out);
    // Both old-account trees receive EOF and pause at `held eof`.
    let (gate1, gate2) = within("both trees enter EOF", async {
        tokio::select! {
            done = &mut signing_out => panic!("sign_out finished before old trees exited: {done:?}"),
            gates = async {
                let (_, g1) = world.events.after("held eof ").await;
                let (_, g2) = world.events.after("held eof ").await;
                (g1, g2)
            } => gates,
        }
    })
    .await;

    // While old-account trees are still exiting: concurrent opens are gated, and Mixdog's sign-in cleanup
    // (`forget_sign_in`, which removes `settings.json` and `acp_token.json`) has not run yet.
    let gated = world.agents.session(&c, &world.preset, world.folder("c"), None, None).await;
    assert!(gated.is_err(), "concurrent open during sign-out must be rejected");
    assert!(exists(&settings_file), "sign-in files must not be cleared by forget_sign_in while old-account trees are still alive");
    assert_eq!(live_tree_count(&trees), 2, "both old trees still alive while held");

    // Release both old-account trees; sign-out now finishes, logs out once, and clears all sign-in files.
    drop(gate1);
    drop(gate2);
    assert_eq!(within("sign_out finishes", &mut signing_out).await, Ok(()));
    assert_eq!(world.logged("logout"), 1, "logout sent once across multiple running servers: {:?}", world.log());
    assert_eq!(world.logged("start acp"), 2, "no extra server spawned for logout when servers were running: {:?}", world.log());
    assert!(!exists(&settings_file) && credential_of(&world).is_none(), "sign-in files removed after all old trees exited");
    for tree in trees {
        wait_tree_reaped("old account tree reaped", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// App shutdown (`Agents::shutdown`) on `PerSessionServer` rejects new starts and awaits opening, running, and
/// already-stopping trees (including helper children and unpack temp dirs) before resolving.
#[tokio::test]
async fn per_session_server_app_stop_rejects_starts_and_awaits_opening_running_and_stopping_trees() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_HOLD_NEW", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let (a, b, c, d) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"), ThreadId::from("sess_c"), ThreadId::from("sess_d"));

    // Open A and B (releasing each one's held session/new gate so they reach live state).
    let open_a = world.agents.session(&a, &world.preset, world.folder("a"), None, None);
    let release_a = async {
        let (_, gate) = world.events.after("held session/new ").await;
        drop(gate);
    };
    let (res_a, ()) = within("open A", async { tokio::join!(open_a, release_a) }).await;
    assert!(res_a.is_ok(), "{:?}", res_a.err());

    let open_b = world.agents.session(&b, &world.preset, world.folder("b"), None, None);
    let release_b = async {
        let (_, gate) = world.events.after("held session/new ").await;
        drop(gate);
    };
    let (res_b, ()) = within("open B", async { tokio::join!(open_b, release_b) }).await;
    assert!(res_b.is_ok(), "{:?}", res_b.err());

    // Tree A enters stopping state (`release` -> paused at `held eof`).
    world.agents.release(&a);
    let (_, eof_a) = within("A enters EOF", world.events.after("held eof ")).await;

    // Tree C enters opening state (paused at `held session/new`).
    let opening_c = world.agents.session(&c, &world.preset, world.folder("c"), None, None);
    tokio::pin!(opening_c);
    let _hold_new_c = within("C reaches session/new", async {
        tokio::select! {
            res = &mut opening_c => panic!("C opened while held: {:?}", res.err()),
            (_, gate) = world.events.after("held session/new ") => gate,
        }
    })
    .await;

    let trees = recorded_server_trees(pid_dir.path());
    assert_eq!(trees.len(), 3, "stopping A + running B + opening C = 3 trees: {trees:?}");
    assert_eq!(live_tree_count(&trees), 3);

    // Start app shutdown: B (running) and C (opening) both receive EOF and pause at `held eof`.
    let shutdown = world.agents.shutdown();
    tokio::pin!(shutdown);
    let (eof_b, eof_c) = within("B and C enter EOF on shutdown", async {
        tokio::select! {
            () = &mut shutdown => panic!("shutdown resolved while trees were still stopping"),
            gates = async {
                let (_, g1) = world.events.after("held eof ").await;
                let (_, g2) = world.events.after("held eof ").await;
                (g1, g2)
            } => gates,
        }
    })
    .await;

    // New starts during/after shutdown are rejected immediately, and shutdown stays pending while any tree lives.
    let late = world.agents.session(&d, &world.preset, world.folder("d"), None, None).await;
    assert!(matches!(late, Err(Refusal::Closed)), "start after shutdown must be refused: {:?}", late.err());
    tokio::select! {
        () = &mut shutdown => panic!("shutdown must await all three trees"),
        () = tokio::time::sleep(Duration::from_millis(60)) => {}
    }

    // Release all three trees (stopping A, running B, opening C); shutdown resolves once all exit.
    drop(eof_a);
    drop(eof_b);
    drop(eof_c);
    within("shutdown completes", &mut shutdown).await;
    let res_c = within("opening C finishes", &mut opening_c).await;
    assert!(matches!(res_c, Err(Refusal::Closed)), "opening C refused on shutdown: {:?}", res_c.err());

    for tree in trees {
        wait_tree_reaped("tree reaped at shutdown", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
    assert!(world.processes.list().iter().all(|process| process.exit == Some(CLOSED)), "{:?}", world.log());
}

/// Prewarm (`start_ahead`) spawns zero processes for `PerSessionServer`, a quota read is the answer of a server of its
/// own that ends with it, never a session added to a live dedicated server nor the CLI's report, and failed or cancelled
/// opens reap their trees cleanly.
#[tokio::test]
async fn per_session_server_prewarm_quota_and_failed_or_cancelled_opens_leave_no_leaked_trees() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)], |_, _| {});
    let cli = world.agents.presets().iter().find(|p| p.id == "antigravity-cli").expect("cli preset").clone();
    assert!(matches!(within("official look", world.agents.look(&world.preset)).await, Some(Readiness::Ready { .. })));
    assert!(matches!(within("cli look", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));

    // 1. Prewarm (`start_ahead`) is a no-op for `PerSessionServer` (baseline after `look(&cli)`'s probe).
    let starts_before = world.logged("start acp");
    let opens_before = world.logged("session/new");
    let trees_before = recorded_server_trees(pid_dir.path()).len();
    let a = ThreadId::from("sess_a");
    world.agents.start_ahead(&a, &world.preset);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(world.logged("start acp"), starts_before, "prewarm must not start a PerSessionServer: {:?}", world.log());
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), trees_before, "prewarm must not spawn any tree");

    // 2. A quota read while a dedicated server session is live is the answer of a server started for it, whose tree ends
    // with the read; the live tree is given no second session, and the CLI's report, of the CLI's own sign-in, does not
    // stand in for the server's.
    assert!(world.answer_in(&a, &world.cwd(), "whoami").await.starts_with("session=sess-1 "));
    let conn_a = world.agents.running(&a).expect("a's session").connection.clone();
    let trees_live = recorded_server_trees(pid_dir.path());
    within("quota read", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");
    assert_eq!((world.logged("usage"), world.logged("usage prompt")), (0, 1), "no CLI report was run for the server: {:?}", world.log());
    assert_eq!(world.logged("session/new"), opens_before + 2, "the thread's session and the quota server's: {:?}", world.log());
    assert_eq!(world.logged("start acp"), starts_before + 2, "one server started for the quota: {:?}", world.log());
    for tree in recorded_server_trees(pid_dir.path()).into_iter().filter(|tree| !trees_live.contains(tree)) {
        wait_tree_reaped("the quota server's tree", tree).await;
    }
    assert!(!conn_a.exited().is_cancelled(), "live session tree unaffected by quota read");
    within("quota world shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("quota tree reaped", tree).await;
    }

    // 3. Failed `session/new` reaps its dedicated server tree, helper child, and temp dir.
    let fail_pids = tempfile::tempdir().expect("fail pid dir");
    let fail_pids_str = fail_pids.path().to_string_lossy().into_owned();
    let failing = World::official(&[("FAKE_AGENT_FAIL_NEW", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &fail_pids_str)]);
    let err = within("failed open", failing.agents.session(&thread(), &failing.preset, failing.cwd(), None, None)).await;
    assert!(matches!(err, Err(Refusal::Fault(_))), "failed session/new returns fault: {:?}", err.err());
    within("failing shutdown", failing.agents.shutdown()).await;
    let fail_trees = recorded_server_trees(fail_pids.path());
    assert_eq!(fail_trees.len(), 1);
    wait_tree_reaped("failed open tree reaped", &fail_trees[0]).await;
    assert!(failing.server_temps().iter().all(|temp| !exists(temp)));

    // 4. Cancelled open (dropped while `session/new` is silent) reaps its server tree, helper child, and temp dir.
    let cancel_pids = tempfile::tempdir().expect("cancel pid dir");
    let cancel_pids_str = cancel_pids.path().to_string_lossy().into_owned();
    let silent = World::official(&[("FAKE_AGENT_SILENT_NEW", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &cancel_pids_str)]);
    {
        let tid = thread();
        let opening = silent.agents.session(&tid, &silent.preset, silent.cwd(), None, None);
        tokio::pin!(opening);
        within("silent open reaches session/new", async {
            tokio::select! {
                res = &mut opening => panic!("silent session/new answered unexpectedly: {:?}", res.err()),
                () = silent.logs("session/new") => {}
            }
        })
        .await;
    }
    let cancel_trees = recorded_server_trees(cancel_pids.path());
    assert_eq!(cancel_trees.len(), 1);
    wait_tree_reaped("cancelled open tree reaped", &cancel_trees[0]).await;
    within("silent shutdown", silent.agents.shutdown()).await;
    assert!(silent.server_temps().iter().all(|temp| !exists(temp)));
    assert!(silent.processes.list().iter().all(|process| process.exit == Some(CLOSED)), "{:?}", silent.log());
}

/// Sign-out racing app stop: a temporary logout server started when no session is running is tracked in `own_servers`
/// and awaited through exit by `Agents::shutdown`, and no logout server can start after shutdown completes.
#[tokio::test]
async fn per_session_server_sign_out_logout_server_is_awaited_by_app_stop() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_INIT", "1"), ("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);

    assert_eq!(world.checked().await["state"], "ready");

    // Start sign_out with zero running sessions so it spawns a dedicated temporary logout server.
    let signing_out = world.agents.sign_out(&world.preset);
    tokio::pin!(signing_out);
    let init_gate = within("logout server reaches initialize", async {
        tokio::select! {
            done = &mut signing_out => panic!("sign_out finished while logout init was held: {done:?}"),
            gate = world.events.told("held initialize") => gate,
        }
    })
    .await;

    // App shutdown starts while the logout server is active: shutdown cancels it and must wait for its EOF exit.
    let shutdown = world.agents.shutdown();
    tokio::pin!(shutdown);
    let eof_gate = within("logout server receives EOF on shutdown", async {
        tokio::select! {
            () = &mut shutdown => panic!("shutdown resolved while logout server was still running"),
            (_, gate) = world.events.after("held eof ") => gate,
        }
    })
    .await;
    drop(init_gate);

    // Shutdown stays pending while the logout server is held at EOF.
    tokio::select! {
        () = &mut shutdown => panic!("shutdown must await logout server tree exit"),
        () = tokio::time::sleep(Duration::from_millis(60)) => {}
    }

    // Releasing the logout server lets shutdown and sign_out finish cleanly with zero surviving trees or temp dirs.
    drop(eof_gate);
    within("shutdown completes after logout server exits", &mut shutdown).await;
    assert!(within("sign_out finishes with error on shutdown", &mut signing_out).await.is_err());
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("logout tree reaped", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));

    // Calling sign_out again after shutdown spawns nothing.
    let starts_before = world.logged("start acp");
    assert!(world.agents.sign_out(&world.preset).await.is_err());
    assert_eq!(world.logged("start acp"), starts_before, "no logout server may start after shutdown");
}

/// App stop arriving during sign-out must not let `sign_out` bypass unfinished stops and clear credentials while
/// old-account trees are still running.
#[tokio::test]
async fn per_session_server_app_stop_during_sign_out_never_clears_credentials_while_old_trees_run() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    assert_eq!(world.checked().await["state"], "ready");

    let (a, b) = (ThreadId::from("sess_so_a"), ThreadId::from("sess_so_b"));
    world.answer_in(&a, &world.folder("a"), "whoami").await;
    world.answer_in(&b, &world.folder("b"), "whoami").await;
    let trees = recorded_server_trees(pid_dir.path());
    assert_eq!(trees.len(), 2);
    let settings_file = home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("settings.json");
    assert!(exists(&settings_file), "settings.json exists before sign-out");

    // Start sign_out: both old-account trees enter EOF and pause at `held eof`.
    let signing_out = world.agents.sign_out(&world.preset);
    tokio::pin!(signing_out);
    let (gate1, gate2) = within("both trees enter EOF", async {
        tokio::select! {
            done = &mut signing_out => panic!("sign_out finished while trees held: {done:?}"),
            gates = async {
                let (_, g1) = world.events.after("held eof ").await;
                let (_, g2) = world.events.after("held eof ").await;
                (g1, g2)
            } => gates,
        }
    })
    .await;

    // App stop arrives while sign_out is awaiting old-account trees: shutdown must NOT drain `stops` out from under
    // sign_out, so credentials remain intact while the old trees are still alive.
    let shutdown = world.agents.shutdown();
    tokio::pin!(shutdown);
    tokio::select! {
        () = &mut shutdown => panic!("shutdown resolved while old trees were held at EOF"),
        done = &mut signing_out => panic!("sign_out resolved while old trees were held at EOF: {done:?}"),
        () = tokio::time::sleep(Duration::from_millis(80)) => {}
    }
    assert!(exists(&settings_file), "credentials must not be cleared while old-account trees still run");
    assert_eq!(live_tree_count(&trees), 2, "both old trees still alive");

    // Release both trees: both shutdown and sign_out now complete cleanly without spawning a post-shutdown probe.
    let starts_before_release = world.logged("start acp");
    drop(gate1);
    drop(gate2);
    within("shutdown and sign_out finish", async {
        let ((), res) = tokio::join!(&mut shutdown, &mut signing_out);
        assert_eq!(res, Ok(()));
    })
    .await;
    for tree in trees {
        wait_tree_reaped("old tree reaped", tree).await;
    }
    assert!(!exists(&settings_file), "credentials cleared once old trees exited");
    assert_eq!(world.logged("start acp"), starts_before_release, "sign_out must not spawn a probe after shutdown");
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// Two opens of the same thread in a row: the second open synchronously closes the superseded open's server tree and
/// waits for it to exit before starting its replacement, so one thread never has two live trees at once.
#[tokio::test]
async fn per_session_server_superseded_thread_open_exits_before_replacement_starts() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_NEW", "1"), ("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let tid = ThreadId::from("sess_superseded");
    let cwd = world.folder("superseded");

    // Start open #1 and pause it inside `session/new` (one live server tree).
    let open1 = world.agents.session(&tid, &world.preset, cwd.clone(), None, None);
    tokio::pin!(open1);
    let hold_new_1 = within("open #1 reaches session/new", async {
        tokio::select! {
            res = &mut open1 => panic!("open #1 answered while held: {:?}", res.err()),
            (_, gate) = world.events.after("held session/new ") => gate,
        }
    })
    .await;
    let trees_1 = recorded_server_trees(pid_dir.path());
    assert_eq!(trees_1.len(), 1, "open #1 spawned one tree");

    // Start open #2 for the SAME thread while open #1's future has not been polled again: `begin_opening` closes open #1's
    // tree immediately, and open #2 must wait for tree #1 to exit before starting tree #2.
    let open2 = world.agents.session(&tid, &world.preset, cwd.clone(), None, None);
    tokio::pin!(open2);
    let eof_1 = within("open #1 tree enters EOF when superseded", async {
        tokio::select! {
            res = &mut open2 => panic!("open #2 finished while tree #1 was held at EOF: {:?}", res.err()),
            (_, gate) = world.events.after("held eof ") => gate,
        }
    })
    .await;

    // While tree #1 is still exiting, open #2 must not spawn a second server tree.
    tokio::select! {
        res = &mut open2 => panic!("open #2 finished while tree #1 was still alive: {:?}", res.err()),
        () = tokio::time::sleep(Duration::from_millis(80)) => {}
    }
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 1, "no replacement server may start while superseded tree is alive");

    // Release tree #1; open #2 now spawns tree #2, reaches `session/new`, and completes cleanly.
    drop(hold_new_1);
    drop(eof_1);
    let hold_new_2 = within("open #2 reaches session/new after tree #1 exits", async {
        tokio::select! {
            res = &mut open2 => panic!("open #2 answered while held: {:?}", res.err()),
            (_, gate) = world.events.after("held session/new ") => gate,
        }
    })
    .await;
    wait_tree_reaped("superseded tree #1 already gone when tree #2 starts", &trees_1[0]).await;
    drop(hold_new_2);
    assert!(within("open #2 succeeds", &mut open2).await.is_ok());
    assert!(matches!(within("open #1 returns closed", &mut open1).await, Err(Refusal::Closed)));

    let all_trees = recorded_server_trees(pid_dir.path());
    assert_eq!(all_trees.len(), 2);
    assert_eq!(live_tree_count(&all_trees), 1, "only replacement tree lives");

    let shutdown = world.agents.shutdown();
    let release_eof_2 = async {
        let (_, gate) = world.events.after("held eof ").await;
        drop(gate);
    };
    within("shutdown", async { tokio::join!(shutdown, release_eof_2) }).await;
    for tree in all_trees {
        wait_tree_reaped("tree reaped at shutdown", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// Short-lived search and image sessions run back to back on `PerSessionServer` wait for the previous ephemeral tree
/// to finish stopping before starting the next server, so trees never overlap or accumulate under repetition.
#[tokio::test]
async fn per_session_server_back_to_back_search_and_image_serialize_stopping_trees() {
    use mixdog_tools::web::AcpSearchBackend;

    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let search = mixdog_acp::search::AgentWebSearch::new(world.agents.clone());
    let image = mixdog_acp::image::AgentImageGen::new(world.agents.clone());

    let make_search = || whoami_search("acp-antigravity".into());

    // Search #1 completes and its tree pauses at `held eof`.
    let reply1 = within("search #1", search.search(make_search(), &CancellationToken::new())).await.expect("search #1");
    assert!(!reply1.answer.is_empty());
    let (_, eof_1) = within("search #1 enters EOF", world.events.after("held eof ")).await;
    let trees_after_1 = recorded_server_trees(pid_dir.path());
    assert_eq!(trees_after_1.len(), 1);

    // Search #2 starts back to back while tree #1 is still stopping: it must wait and not spawn tree #2 yet.
    let search2_cancel = CancellationToken::new();
    let search2 = search.search(make_search(), &search2_cancel);
    tokio::pin!(search2);
    tokio::select! {
        res = &mut search2 => panic!("search #2 finished while search #1 tree was still stopping: {res:?}"),
        () = tokio::time::sleep(Duration::from_millis(80)) => {}
    }
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 1, "search #2 must not overlap with stopping search #1 tree");

    // Releasing tree #1 lets search #2 spawn tree #2 and finish; tree #2 then enters EOF.
    drop(eof_1);
    let reply2 = within("search #2 completes", &mut search2).await.expect("search #2");
    assert!(!reply2.answer.is_empty());
    wait_tree_reaped("search #1 tree gone", &trees_after_1[0]).await;
    let (_, eof_2) = within("search #2 enters EOF", world.events.after("held eof ")).await;
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 2);

    // Back-to-back image generation while search #2's tree is still stopping must also wait without overlapping.
    let img_cancel = CancellationToken::new();
    let img = image.generate(
        mixdog_acp::image::AcpImageRequest {
            provider: "acp-antigravity".into(),
            prompt: "a sunset over mountains".into(),
            aspect_ratio: Some("16:9".into()),
            references: Vec::new(),
        },
        &img_cancel,
    );
    tokio::pin!(img);
    tokio::select! {
        res = &mut img => panic!("image gen finished while search #2 tree was still stopping: {res:?}"),
        () = tokio::time::sleep(Duration::from_millis(80)) => {}
    }
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 2, "image gen must not overlap with stopping search #2 tree");

    // Releasing tree #2 lets image gen spawn tree #3 and finish; releasing tree #3 leaves zero live trees.
    drop(eof_2);
    let generated = within("image gen completes", &mut img).await.expect("image gen");
    assert!(!generated.bytes.is_empty());
    let (_, eof_3) = within("image tree enters EOF", world.events.after("held eof ")).await;
    drop(eof_3);

    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("ephemeral tree reaped", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// When a server root exits promptly on EOF while its helper child outlives it (holding a file inside the unpack
/// folder), graceful close must not report finished while the tree's job still has processes, must reap any helper
/// remaining after the grace period, and must remove the unpack folder afterward.
#[tokio::test]
async fn per_session_server_graceful_close_awaits_and_reaps_helper_outliving_root() {
    // 1. Helper outlives root briefly (300 ms, within grace) while holding an unpacked file: stop awaits the helper
    // and then removes the temp dir cleanly.
    {
        let pid_dir = tempfile::tempdir().expect("delay pid dir");
        let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
        let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str), ("FAKE_AGENT_ORPHAN_HELPER", "delay:300")]);
        let a = ThreadId::from("sess_orphan_delay");
        assert!(world.answer_in(&a, &world.folder("delay"), "whoami").await.starts_with("session=sess-1 "));
        let conn = world.agents.running(&a).expect("session").connection.clone();
        let trees = recorded_server_trees(pid_dir.path());
        assert_eq!(trees.len(), 1);
        let (root_pid, helper_pid) = &trees[0];
        assert!(process_alive(root_pid) && process_alive(helper_pid));

        world.agents.release(&a);
        // Wait for root to exit first; while helper still lives, `exited` must not have fired yet.
        within("root exits promptly", async {
            while process_alive(root_pid) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        if process_alive(helper_pid) {
            assert!(!conn.exited().is_cancelled(), "stop must not report finished while helper outlives root");
        }
        within("graceful stop finishes after delayed helper exits", conn.exited().cancelled()).await;
        assert!(!process_alive(helper_pid), "helper must be gone when stop reports finished");
        assert!(!world.processes.tree_alive(conn.handle()), "job/containment must be empty");
        assert!(world.server_temps().iter().all(|temp| !exists(temp)), "unpack temp dir removed after helper exited");
        within("delay world shutdown", world.agents.shutdown()).await;
    }

    // 2. Helper outlives root and never exits on its own (holding an unpacked file): stop stays pending while helper
    // lives, then kills the tree after the grace period and removes the unpack temp dir cleanly.
    {
        let pid_dir = tempfile::tempdir().expect("hang pid dir");
        let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
        let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str), ("FAKE_AGENT_ORPHAN_HELPER", "hang")]);
        // As long as a step of the test may take in real time, so only `pass` below brings the grace to its end.
        let grace = BUDGET;
        world.agents.set_server_grace(grace);
        let b = ThreadId::from("sess_orphan_hang");
        assert!(world.answer_in(&b, &world.folder("hang"), "whoami").await.starts_with("session=sess-1 "));
        let conn = world.agents.running(&b).expect("session").connection.clone();
        let trees = recorded_server_trees(pid_dir.path());
        assert_eq!(trees.len(), 1);
        let (root_pid, helper_pid) = &trees[0];
        assert!(process_alive(root_pid) && process_alive(helper_pid));

        let released = tokio::time::Instant::now();
        world.agents.release(&b);
        within("root exits promptly on EOF", async {
            while process_alive(root_pid) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(process_alive(helper_pid), "hung helper outlived root");
        assert!(!conn.exited().is_cancelled(), "stop must not report finished while hung helper still lives in job");

        // After the grace, kill_tree ends the surviving helper and removes the unpack temp folder.
        within("the root's exit is known", async {
            while world.exit_of(conn.handle()).is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        // No further than the grace: the kill after it waits for real processes to end.
        pass(grace.saturating_sub(released.elapsed())).await;
        within("graceful stop reaps hung helper after grace", conn.exited().cancelled()).await;
        assert!(!process_alive(helper_pid), "hung helper must be reaped after grace");
        assert!(!world.processes.tree_alive(conn.handle()), "job/containment must be empty after kill_tree");
        assert!(world.server_temps().iter().all(|temp| !exists(temp)), "unpack temp dir removed once helper was killed");
        within("hang world shutdown", world.agents.shutdown()).await;
    }
}

/// Prewarming standby for `ProcessScope::PerSessionServer` caps at 1 server tree, `start_ahead` stays a no-op,
/// claiming a ready standby skips spawn + `initialize` without auto-spawning a replacement, additional concurrent
/// sessions cold-start normally, and ephemeral (`search`) runs never claim standby.
#[tokio::test]
async fn per_session_server_standby_cap_one_and_claim_skips_spawn_and_initialize() {
    use mixdog_tools::web::AcpSearchBackend;

    let pid_dir = tempfile::tempdir().expect("standby cap pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let _ = world.checked().await;

    // Repeated warm_standby / sync_standby calls and start_ahead must spawn at most 1 standby server tree.
    world.agents.warm_standby(&world.preset);
    world.agents.warm_standby(&world.preset);
    world.agents.sync_standby(&[world.preset.provider.clone()]);
    world.agents.start_ahead(&ThreadId::from("sess_ahead_noop"), &world.preset);

    world.logs("initialize").await;
    within("standby tree recorded", async {
        while recorded_server_trees(pid_dir.path()).is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(world.logged("start acp"), 1, "standby cap must stay 1: {:?}", world.log());
    assert_eq!(world.logged("initialize"), 1, "standby initializes once: {:?}", world.log());
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 1);

    // Thread A claims the ready standby: no second spawn or initialize occurs, and no replacement standby auto-spawns.
    let a = ThreadId::from("sess_standby_a");
    assert!(world.answer_in(&a, &world.folder("a"), "whoami").await.starts_with("session=sess-1 "));
    assert_eq!(world.logged("start acp"), 1, "claiming ready standby skipped spawn: {:?}", world.log());
    assert_eq!(world.logged("initialize"), 1, "claiming ready standby skipped initialize: {:?}", world.log());
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 1);

    // Thread B cold-starts normally because claiming A did not auto-spawn another standby.
    let b = ThreadId::from("sess_standby_b");
    assert!(world.answer_in(&b, &world.folder("b"), "whoami").await.starts_with("session=sess-1 "));
    assert_eq!(world.logged("start acp"), 2, "second concurrent session cold-started: {:?}", world.log());
    assert_eq!(world.logged("initialize"), 2, "{:?}", world.log());

    // Prewarm a fresh standby (#3), then run ephemeral search: search must never claim standby #3 (it spawns #4),
    // leaving standby #3 ready for Thread C without spawning #5.
    world.agents.warm_standby(&world.preset);
    within("standby #3 initialized", async {
        while world.logged("initialize") < 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let search = mixdog_acp::search::AgentWebSearch::new(world.agents.clone());
    let search_reply =
        within("ephemeral search", search.search(whoami_search(world.preset.provider.clone()), &CancellationToken::new())).await.expect("ephemeral search");
    assert!(!search_reply.answer.is_empty());
    assert_eq!(world.logged("start acp"), 4, "ephemeral search spawned its own tree without claiming standby: {:?}", world.log());

    let c = ThreadId::from("sess_standby_c");
    assert!(world.answer_in(&c, &world.folder("c"), "whoami").await.starts_with("session=sess-1 "));
    assert_eq!(world.logged("start acp"), 4, "thread C claimed untouched standby #3: {:?}", world.log());
    assert_eq!(world.logged("initialize"), 4, "{:?}", world.log());

    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("standby cap test tree reaped", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// Opening a `ProcessScope::PerSessionServer` thread session while standby `initialize` is still in flight adopts
/// that in-flight standby instead of spawning a duplicate server tree.
#[tokio::test]
async fn per_session_server_standby_in_flight_adoption_avoids_double_spawn() {
    let pid_dir = tempfile::tempdir().expect("standby inflight pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_INIT", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let _ = world.checked().await;

    world.agents.warm_standby(&world.preset);
    let held_init = within("standby reaches held initialize", world.events.told("held initialize")).await;
    assert_eq!(world.logged("start acp"), 1, "{:?}", world.log());

    let a = ThreadId::from("sess_standby_adopt");
    let adopt_dir = world.folder("adopt");
    let surface = Surface::default();
    let turn = world.prompt_in(&a, &adopt_dir, &surface, "whoami", None, CancellationToken::new());
    tokio::pin!(turn);
    tokio::select! {
        end = &mut turn => panic!("turn finished while adopted standby initialize was still held: {end:?}"),
        () = tokio::time::sleep(Duration::from_millis(80)) => {}
    }
    assert_eq!(world.logged("start acp"), 1, "adopting in-flight standby must not spawn a second server: {:?}", world.log());

    // Releasing held initialize completes thread A on the single adopted server tree.
    drop(held_init);
    let end = within("adopted turn completes", &mut turn).await;
    assert!(completed_text(&end).starts_with("session=sess-1 "), "{end:?}");
    assert_eq!(world.logged("start acp"), 1, "{:?}", world.log());
    assert_eq!(world.logged("initialize"), 1, "{:?}", world.log());
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 1);

    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("adopted standby tree reaped", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// Releasing an unused standby immediately tears down its process tree and removes its unpack temp directory.
#[tokio::test]
async fn per_session_server_standby_release_reaps_process_and_temp_dir() {
    let pid_dir = tempfile::tempdir().expect("standby release pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let _ = world.checked().await;

    world.agents.sync_standby(&[world.preset.provider.clone()]);
    world.logs("initialize").await;
    within("standby tree recorded", async {
        while recorded_server_trees(pid_dir.path()).is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let trees = recorded_server_trees(pid_dir.path());
    assert_eq!(trees.len(), 1);
    let temps = world.server_temps();
    assert!(!temps.is_empty() && temps.iter().any(|temp| exists(temp)), "standby created unpack temp dir");

    world.agents.sync_standby(&[]);
    wait_tree_reaped("released standby tree reaped", &trees[0]).await;
    within("standby unpack temp dir removed", async {
        while world.server_temps().iter().any(|temp| exists(temp)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    within("shutdown", world.agents.shutdown()).await;
}

/// Sign-out and shutdown both reap any unclaimed standby server tree and its unpack temp directory.
#[tokio::test]
async fn per_session_server_standby_reaped_on_sign_out_and_shutdown() {
    // 1. Sign-out reaps standby tree and temp dir.
    {
        let pid_dir = tempfile::tempdir().expect("standby signout pid dir");
        let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
        let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
        let _ = world.checked().await;

        world.agents.warm_standby(&world.preset);
        world.logs("initialize").await;
        within("standby tree recorded before sign_out", async {
            while recorded_server_trees(pid_dir.path()).is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        let trees = recorded_server_trees(pid_dir.path());
        assert_eq!(trees.len(), 1);

        within("sign_out completes", world.agents.sign_out(&world.preset)).await.expect("sign_out");
        wait_tree_reaped("standby tree reaped on sign_out", &trees[0]).await;
        within("standby temp dir removed on sign_out", async {
            while world.server_temps().iter().any(|temp| exists(temp)) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        within("sign_out world shutdown", world.agents.shutdown()).await;
    }

    // 2. Shutdown reaps standby tree and temp dir.
    {
        let pid_dir = tempfile::tempdir().expect("standby shutdown pid dir");
        let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
        let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
        let _ = world.checked().await;

        world.agents.warm_standby(&world.preset);
        world.logs("initialize").await;
        within("standby tree recorded before shutdown", async {
            while recorded_server_trees(pid_dir.path()).is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        let trees = recorded_server_trees(pid_dir.path());
        assert_eq!(trees.len(), 1);

        within("shutdown reaps standby", world.agents.shutdown()).await;
        wait_tree_reaped("standby tree reaped on shutdown", &trees[0]).await;
        assert!(world.server_temps().iter().all(|temp| !exists(temp)));
    }
}
