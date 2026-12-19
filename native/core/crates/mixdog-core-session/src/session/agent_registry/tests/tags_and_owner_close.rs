//! Tags and owner closes: who a closed session's tag goes to, and scoped resolves.

use super::*;

/// `worker-row-released.test.mjs` "close → restart + scan keeps the agent released" and "the
/// marker expires after 7 days on read": the owner's close survives a restart and a session
/// scan, and its `released` reading ends exactly at the TTL.
#[tokio::test]
async fn an_owner_close_keeps_the_agent_released_for_seven_days() {
    let rig = Rig::new();
    let created = at(NOW - HOUR);
    let rev = obj(json!({
        "id": "sess_rel_1", "agentTag": "rev", "ownerSessionId": "lead-rel", "parentSessionId": "lead-rel",
        "agent": "reviewer", "provider": "anthropic-oauth", "status": "idle",
        "createdAt": created, "updatedAt": created, "lastUsedAt": created,
    }));
    *rig.store.sessions.lock().unwrap() = vec![rev.clone()];
    rig.store.touch_sessions();
    let scope = lead("lead-rel");
    let row_of = |registry: &AgentRegistry| {
        let st = registry.lock();
        st.rows(&scope, registry.now()).into_iter().find(|r| r["tag"] == "rev")
    };

    let first = rig.registry();
    first.refresh_tags_from_sessions(false, &scope).await.unwrap();
    first.bind_tag("rev", &session_facts(&rev), &at(NOW)).await;
    assert!(!row_of(&first).expect("bound").contains_key("released"));
    // `close`: the row goes and the owner's marker is set.
    first.forget_terminal_session(Some("rev"), "sess_rel_1");
    first.mark_released(&["sess_rel_1".into()]);
    assert_eq!(rig.store.map("sess_rel_1"), Some(obj(json!({ "releasedAt": at(NOW) }))));

    let second = rig.registry();
    second.refresh_tags_from_sessions(true, &scope).await.unwrap();
    // DECIDED DEPARTURE FROM NODE: this is what Node recorded and what a `send` still relies on (a closed agent is
    // revived by its tag). A SPAWN no longer sees it: `ResolveOptions::skip_released` frees the tag for a new session
    // (`a_spawn_resolve_gives_a_closed_session_its_tag_up`).
    assert_eq!(second.tag_session("rev").as_deref(), Some("sess_rel_1"), "the scan binds it again");
    assert_eq!(row_of(&second).expect("re-indexed")["released"], json!(true));
    assert!(!rig.store.map("sess_rel_1").unwrap().contains_key("released"), "released is never stored");

    rig.clock.0.store(NOW + 6 * DAY, Ordering::SeqCst);
    assert_eq!(row_of(&second).expect("row")["released"], json!(true), "still released on day 6");
    rig.clock.0.store(NOW + 7 * DAY + 1, Ordering::SeqCst);
    assert!(!row_of(&second).expect("row").contains_key("released"), "not released once 7 days passed");
}

/// DECIDED DEPARTURE FROM NODE: a spawn resolving the tag of an agent its owner closed finds the tag free (Node's scan
/// bound the closed session again and the spawn reused it, whatever it asked for), a send still reaches the closed
/// agent, and a new session that takes the tag is the one both resolve to, not an ambiguity with the closed one.
#[tokio::test]
async fn a_spawn_resolve_gives_a_closed_session_its_tag_up() {
    let rig = Rig::new();
    let created = at(NOW - HOUR);
    let row = |id: &str, cwd: &str| {
        obj(json!({
            "id": id, "agentTag": "rev", "ownerSessionId": "lead-rel", "parentSessionId": "lead-rel",
            "agent": "reviewer", "provider": "anthropic-oauth", "status": "idle", "cwd": cwd,
            "createdAt": created, "updatedAt": created, "lastUsedAt": created,
        }))
    };
    let (old, new) = (row("sess_rel_1", "/a"), row("sess_rel_2", "/b"));
    *rig.store.sessions.lock().unwrap() = vec![old.clone()];
    rig.store.touch_sessions();
    let scope = lead("lead-rel");
    let registry = rig.registry();
    registry.refresh_tags_from_sessions(false, &scope).await.unwrap();
    registry.bind_tag("rev", &session_facts(&old), &at(NOW)).await;
    registry.forget_terminal_session(Some("rev"), "sess_rel_1");
    registry.mark_released(&["sess_rel_1".into()]);

    let scan = ResolveOptions { scan_sessions: true, ..ResolveOptions::default() };
    // A send's scan binds the closed agent again (it is revived by its tag).
    registry.refresh_tags_from_sessions(true, &scope).await.unwrap();
    assert_eq!(registry.resolve_tag("rev", &scope, scan).await, Ok(Some("sess_rel_1".into())), "a send reaches a closed agent");
    // A spawn finds the tag free, however long ago the close was, and the scan does not take it back.
    let spawn = ResolveOptions { scan_sessions: true, skip_released: true, ..ResolveOptions::default() };
    assert_eq!(registry.resolve_tag("rev", &scope, spawn).await, Ok(None));
    assert_eq!(registry.tag_session("rev"), None);
    assert!(registry.is_released("sess_rel_1"), "the release marker stays");
    // The new session takes the tag; later scans resolve to it, never to both.
    *rig.store.sessions.lock().unwrap() = vec![old.clone(), new.clone()];
    rig.store.touch_sessions();
    registry.bind_tag("rev", &session_facts(&new), &at(NOW)).await;
    registry.refresh_tags_from_sessions(true, &scope).await.unwrap();
    assert_eq!(registry.resolve_tag("rev", &scope, scan).await, Ok(Some("sess_rel_2".into())));
}

/// A closed session yields its tag only to a session of the same owner: another lead's live agent under the same tag never
/// hides the caller's own closed one, so a send (`recover`: a scan) revives it, and the other lead's binding stays.
#[tokio::test]
async fn another_owners_binding_of_the_tag_does_not_hide_a_closed_session() {
    let rig = Rig::new();
    let created = at(NOW - HOUR);
    let row = |id: &str, owner: &str| {
        obj(json!({
            "id": id, "agentTag": "rev", "ownerSessionId": owner, "parentSessionId": owner,
            "agent": "reviewer", "provider": "anthropic-oauth", "status": "idle", "cwd": "/w",
            "createdAt": created, "updatedAt": created, "lastUsedAt": created,
        }))
    };
    let (mine, theirs) = (row("sess_a", "lead-a"), row("sess_b", "lead-b"));
    *rig.store.sessions.lock().unwrap() = vec![mine.clone(), theirs.clone()];
    rig.store.touch_sessions();
    let (scope_a, scope_b) = (lead("lead-a"), lead("lead-b"));
    let registry = rig.registry();
    registry.refresh_tags_from_sessions(false, &scope_a).await.unwrap();
    registry.bind_tag("rev", &session_facts(&mine), &at(NOW)).await;
    registry.forget_terminal_session(Some("rev"), "sess_a");
    registry.mark_released(&["sess_a".into()]);
    registry.bind_tag("rev", &session_facts(&theirs), &at(NOW)).await;

    let scan = ResolveOptions { scan_sessions: true, ..ResolveOptions::default() };
    assert_eq!(registry.resolve_tag("rev", &scope_a, scan).await, Ok(Some("sess_a".into())), "A's own closed session is revived");
    assert_eq!(registry.resolve_tag("rev", &scope_b, scan).await, Ok(Some("sess_b".into())));
    assert_eq!(registry.tag_session("rev").as_deref(), Some("sess_b"), "B's binding is untouched");
}

/// "Same owner" is the identity the scope rules use: a closed session yields its tag to an open one of the same owner
/// session, or, where no owner session is named, of the same host process; sessions of different host processes stay an
/// ambiguity (a global scanning resolve), and sessions with no owner identity are never the same owner.
#[tokio::test]
async fn a_closed_session_yields_its_tag_only_to_the_same_owner_identity() {
    let created = at(NOW - HOUR);
    let row = |id: &str, session_owner: &str, pid: Option<u64>| {
        obj(json!({
            "id": id, "agentTag": "rev", "ownerSessionId": session_owner, "parentSessionId": session_owner,
            "clientHostPid": pid, "agent": "reviewer", "provider": "anthropic-oauth", "status": "idle", "cwd": "/w",
            "createdAt": created, "updatedAt": created, "lastUsedAt": created,
        }))
    };
    let global = ResolveOptions { scan_sessions: true, ..ResolveOptions::default() };
    // (closed session, open session, what a global scanning resolve answers)
    let cases = [
        (
            "host pids 1 and 2",
            row("sess_c", "", Some(1)),
            row("sess_o", "", Some(2)),
            Err("agent: tag \"rev\" is ambiguous across terminals; use sessionId".to_owned()),
        ),
        ("one host pid", row("sess_c", "", Some(1)), row("sess_o", "", Some(1)), Ok(Some("sess_o".to_owned()))),
        (
            "no owner identity",
            row("sess_c", "", None),
            row("sess_o", "", None),
            Err("agent: tag \"rev\" is ambiguous across terminals; use sessionId".to_owned()),
        ),
        ("owner sessions", row("sess_c", "lead-a", Some(1)), row("sess_o", "lead-a", Some(2)), Ok(Some("sess_o".to_owned()))),
        (
            "owner session and a host process",
            row("sess_c", "lead-a", Some(1)),
            row("sess_o", "", Some(1)),
            Err("agent: tag \"rev\" is ambiguous across terminals; use sessionId".to_owned()),
        ),
    ];
    for (name, closed, open, want) in cases {
        let rig = Rig::new();
        *rig.store.sessions.lock().unwrap() = vec![closed.clone(), open.clone()];
        rig.store.touch_sessions();
        let registry = rig.registry();
        registry.reload().await.unwrap();
        registry.mark_released(&["sess_c".into()]);
        assert_eq!(registry.resolve_tag("rev", &Scope::default(), global).await, want, "{name}");
    }
}

/// An agent its owner closed is released for the list (Node's list drops a closed agent): the marker reads
/// released until a turn starts on the session or the TTL passes, and a session never closed is not.
#[tokio::test]
async fn a_closed_agent_reads_released_until_a_turn_starts_or_the_marker_expires() {
    let rig = Rig::new();
    let registry = rig.registry();
    assert!(!registry.is_released("sess_idle_closed"), "no marker, not released");
    registry.mark_released(&["sess_idle_closed".into()]);
    assert!(registry.is_released("sess_idle_closed"));
    assert!(!registry.is_released("sess_other"));
    crate::session::TurnStarts::turn_started(&registry, &mixdog_core_api::ids::ThreadId::from("sess_idle_closed"), &"turn".into());
    assert!(!registry.is_released("sess_idle_closed"), "a turn on it lifts the release");
    registry.mark_released(&["sess_idle_closed".into()]);
    rig.clock.0.store(NOW + 7 * DAY + 1, Ordering::SeqCst);
    assert!(!registry.is_released("sess_idle_closed"), "the marker expires with the TTL");
}

/// `close-flow.stale-tag` shape: a tag without a session in scope does not resolve; a tag
/// bound twice across terminals is ambiguous; a row of another owner is invisible.
#[tokio::test]
async fn tags_resolve_inside_the_callers_scope_only() {
    let rig = Rig::new();
    for (id, owner) in [("sess_a", "lead-a"), ("sess_b", "lead-b")] {
        let header = obj(json!({
            "agentTag": "rev", "parentSessionId": owner, "ownerSessionId": owner, "agent": "reviewer",
            "status": "idle", "createdAt": at(NOW - HOUR), "cwd": "/w",
        }));
        rig.live.headers.lock().unwrap().insert(id.into(), header);
    }
    let registry = rig.registry();
    registry.refresh_tags_from_sessions(true, &lead("lead-a")).await.unwrap();
    let none = ResolveOptions::default();
    assert_eq!(registry.resolve_tag("rev", &lead("lead-a"), none).await, Ok(Some("sess_a".into())));
    // lead-b's session is not indexed yet: only a scan finds it.
    assert_eq!(registry.resolve_tag("rev", &lead("lead-b"), none).await, Ok(None));
    let scan = ResolveOptions { scan_sessions: true, ..none };
    assert_eq!(registry.resolve_tag("rev", &lead("lead-b"), scan).await, Ok(Some("sess_b".into())));
    assert_eq!(registry.resolve_tag("rev", &lead("lead-c"), none).await, Ok(None));
    assert_eq!(registry.resolve_tag("sess_b", &lead("lead-a"), none).await, Ok(None));
    let everyone = Scope::default();
    assert_eq!(registry.resolve_tag("rev", &everyone, scan).await, Err("agent: tag \"rev\" is ambiguous across terminals; use sessionId".into()));
    // A trace check of an ambiguous tag raises the resolver's error to the caller.
    assert_eq!(
        TerminalTrace::has_terminal_trace(&registry, "rev", &everyone).await,
        Err("agent: tag \"rev\" is ambiguous across terminals; use sessionId".into())
    );
    assert_eq!(TerminalTrace::has_terminal_trace(&registry, "rev", &lead("lead-a")).await, Ok(false), "live: reused");
    let rows: Vec<String> = registry.read_worker_rows(&lead("lead-b")).unwrap().into_iter().map(|r| r.session_id).collect();
    assert_eq!(rows, ["sess_b"]);

    let mut alias = rig.live.headers.lock().unwrap()["sess_a"].clone();
    alias.insert("agentTag".into(), json!("sess_a"));
    rig.live.headers.lock().unwrap().insert("sess_other".into(), alias);
    assert_eq!(registry.resolve_tag("sess_a", &lead("lead-a"), scan).await, Ok(Some("sess_a".into())));
    assert_eq!(registry.resolve_tag_before_id("sess_a", &lead("lead-a"), scan).await, Ok(Some("sess_other".into())));
    assert_eq!(registry.resolve_tag_before_id("sess_a", &lead("lead-b"), scan).await, Ok(None));
}
