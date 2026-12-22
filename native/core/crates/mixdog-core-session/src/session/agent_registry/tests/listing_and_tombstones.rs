//! Listings, lookups and tombstones: what a delete, a reap and an unload leave in the registry.

use super::*;

/// B-15: a close that stopped a running turn leaves the session reading `cancelled` after a restart too: the mark is on its worker
/// row, so the next process's scan builds the closed agent no open idle row; a turn that starts on it takes the mark off the row.
#[tokio::test]
async fn a_close_that_stopped_a_turn_is_still_read_cancelled_by_the_next_process() {
    let rig = Rig::new();
    rig.live.headers.lock().unwrap().insert("s1".to_owned(), session("s1", "t1", &at(NOW), json!({})));
    rig.store.write("s1", Some(worker_row("s1", "t1", json!({}))));
    let state = |row: &Row| (row.get("status").cloned(), row.get("stage").cloned());
    let cancelled = (Some(json!("cancelled")), Some(json!("cancelled")));

    let first = rig.registry();
    first.refresh_tags_from_sessions(false, &lead("lead-a")).await.unwrap();
    assert_ne!(state(&first.session_of("s1").await.expect("the session")), cancelled);
    first.set_cancelled("s1", true);
    assert_eq!(state(&first.session_of("s1").await.expect("the session")), cancelled);

    let next = rig.registry();
    next.refresh_tags_from_sessions(false, &lead("lead-a")).await.unwrap();
    assert_eq!(state(&next.session_of("s1").await.expect("the session")), cancelled, "the next process reads the mark off the row");
    crate::session::TurnStarts::turn_started(&next, &mixdog_core_api::ids::ThreadId::from("s1"), &"turn".into());
    assert_ne!(state(&next.session_of("s1").await.expect("the session")), cancelled, "a turn started on it");
    let after = rig.registry();
    after.refresh_tags_from_sessions(false, &lead("lead-a")).await.unwrap();
    assert_ne!(state(&after.session_of("s1").await.expect("the session")), cancelled, "and the row no longer holds the mark");
}

/// A listing gives the loaded sessions, then each stored agent-only row whole (its members in their order, its numbers exact)
/// in the index's order, without the closed ones and without a loaded one again; a lookup gives a loaded session's header, the
/// stored row of a session not loaded, closed or not, and nothing for a session the index does not list.
#[tokio::test]
async fn a_listing_and_a_lookup_give_the_stored_rows_whole_and_in_order() {
    let rig = Rig::new();
    let stored = [
        json!({ "id": "s-b", "title": "second", "messageCount": 3, "cost": 0.1, "ratio": 1e-7, "nested": { "z": 1, "a": [1, 2.5, "x", null] } }),
        json!({ "zeta": "members in their stored order", "id": "s-closed", "closed": true, "alpha": null }),
        json!({ "agentTag": "t-a", "id": "s-a", "createdAt": at(NOW - HOUR) }),
        json!({ "id": "s-live", "title": "as the index last saw it" }),
    ];
    *rig.store.sessions.lock().unwrap() = stored.iter().map(|row| obj(row.clone())).collect();
    rig.store.touch_sessions();
    let loaded = json!({ "id": "s-live", "title": "loaded" });
    rig.live.headers.lock().unwrap().insert("s-live".to_owned(), obj(loaded.clone()));
    let registry = rig.registry();
    registry.reload().await.unwrap();

    let text = |row: &Row| serde_json::to_string(row).unwrap();
    let listed: Vec<String> = registry.open_sessions().await.iter().map(|row| text(row)).collect();
    assert_eq!(listed, [loaded.to_string(), stored[0].to_string(), stored[2].to_string()]);
    assert_eq!(registry.session_of("s-closed").await.map(|row| text(&row)), Some(stored[1].to_string()));
    assert_eq!(registry.session_of("s-a").await.map(|row| text(&row)), Some(stored[2].to_string()));
    assert_eq!(registry.session_of("s-live").await.map(|row| text(&row)), Some(loaded.to_string()));
    assert!(registry.session_of("s-none").await.is_none());
}

/// `agent send` to a session by its id: an open agent-only session that is not loaded and has neither a worker row nor a tag
/// is resolved, and the lookup the send world makes of it once the resolve has ended (`SessionRows::row`) still finds it.
#[tokio::test]
async fn a_send_to_an_open_session_with_no_worker_row_and_no_tag_reaches_it() {
    let rig = Rig::new();
    let open = session("sess_open", "", &at(NOW - HOUR), json!({ "visibility": "agent-only" }));
    *rig.store.sessions.lock().unwrap() = vec![open.clone()];
    rig.store.touch_sessions();
    let registry = rig.registry();
    registry.reload().await.unwrap();
    assert_eq!(registry.resolve_tag("sess_open", &lead("lead-a"), ResolveOptions::default()).await, Ok(Some("sess_open".into())));
    assert_eq!(registry.session_row("sess_open").await, Some(open));
}

/// The agent-only sessions are read from the index when asked: one the index lists only after the registry loaded is found by
/// a lookup, a resolve of its id, a scanning listing and a resolve of the tag that listing bound; one whose tag a reap
/// tombstoned is neither listed by the scan nor resolved by its tag.
#[tokio::test]
async fn a_session_created_after_boot_is_found_and_a_tombstoned_one_is_not() {
    let rig = Rig::new();
    let reaped = session("sess_gone", "gone", &at(NOW - 2 * HOUR), json!({}));
    *rig.store.sessions.lock().unwrap() = vec![reaped];
    rig.store.touch_sessions();
    rig.store.write("sess_gone", without_row(&obj(json!({ "tombstone": tombstone("gone", &at(NOW - HOUR), json!({})) }))));
    let registry = rig.registry();
    registry.reload().await.unwrap();

    let created = session("sess_new", "fresh", &at(NOW - HOUR / 6), json!({}));
    rig.store.sessions.lock().unwrap().insert(0, created.clone());
    rig.store.touch_sessions();
    let scope = lead("lead-a");
    assert_eq!(registry.session_of("sess_new").await.map(|row| Row::clone(&row)), Some(created));
    assert_eq!(registry.resolve_tag("sess_new", &scope, ResolveOptions::default()).await, Ok(Some("sess_new".into())));
    let listed: Vec<(String, String)> = registry.session_entries(true, &scope).await.into_iter().map(|(tag, row)| (tag, clean(row.get("id")))).collect();
    assert_eq!(listed, [("fresh".to_owned(), "sess_new".to_owned())]);
    assert_eq!(registry.resolve_tag("fresh", &scope, ResolveOptions::default()).await, Ok(Some("sess_new".into())));
    let scan = ResolveOptions { scan_sessions: true, ..ResolveOptions::default() };
    assert_eq!(registry.resolve_tag("gone", &scope, scan).await, Ok(None));
}

/// A settled row past its retention and its continuation window becomes a tombstone when the
/// registry refreshes (`transitionStaleNonterminalRows`); the tombstone keeps the row's keys
/// for the index, and a reuse of the tag consumes it.
#[tokio::test]
async fn a_settled_row_ages_into_a_tombstone_and_a_reuse_consumes_it() {
    let rig = Rig::new();
    let old = at(NOW - 2 * DAY);
    rig.store.write("sess_old", Some(worker_row("sess_old", "fix", json!({ "createdAt": old, "updatedAt": old, "cwd": "/w" }))));
    let registry = rig.registry();
    let scope = lead("lead-a");
    registry.refresh_tags_from_sessions(false, &scope).await.unwrap();
    assert_eq!(
        rig.store.map("sess_old"),
        Some(obj(json!({
            "tag": "fix", "parentSessionId": "lead-a", "ownerSessionId": "lead-a", "clientHostPid": PID,
            "tombstone": {
                "tag": "fix", "agent": "worker", "cwd": "/w", "clientHostPid": PID,
                "parentSessionId": "lead-a", "ownerSessionId": "lead-a", "reapedAt": at(NOW),
            },
        })))
    );
    assert!(registry.read_worker_rows(&scope).unwrap().is_empty());
    let tombstone = registry.tag_tombstone_for_tag("fix", &scope).expect("tombstone");
    assert_eq!((tombstone.session_id.as_str(), tombstone.agent.as_str(), tombstone.cwd.as_str()), ("sess_old", "worker", "/w"));
    assert!(registry.tag_tombstone_for_tag("fix", &lead("lead-b")).is_none());
    registry.consume_tag_tombstone(&tombstone);
    assert!(rig.store.map("sess_old").is_none());
    assert!(registry.read_all_tag_tombstones().is_empty());
}

/// `forgetDeletedSession` (`gone-rows.mjs`): a deleted session's settled row leaves the index as
/// a tombstone; a working row and an owed restart failure stay; a deleted Lead's pool row goes with no
/// tombstone (`forgetLeadSession`).
#[tokio::test]
async fn a_deleted_sessions_settled_row_becomes_a_tombstone() {
    let rig = Rig::new();
    rig.store.write("s-done", Some(worker_row("s-done", "done", json!({ "cwd": "/w" }))));
    rig.store.write("s-busy", Some(worker_row("s-busy", "busy", json!({ "status": "running" }))));
    rig.store.write("s-lead", Some(worker_row("s-lead", "lead", json!({ "agent": "lead" }))));
    let registry = rig.registry();

    assert!(registry.forget_deleted_session(" s-done ").await);
    let map = rig.store.map("s-done").expect("the tombstone stays");
    assert!(!map.contains_key("sessionId"), "the row is gone: {map:?}");
    assert_eq!(
        map["tombstone"],
        json!({
            "tag": "done", "agent": "worker", "cwd": "/w", "clientHostPid": PID,
            "parentSessionId": "lead-a", "ownerSessionId": "lead-a", "reapedAt": at(NOW),
        })
    );
    for kept in ["s-busy", "s-missing", ""] {
        assert!(!registry.forget_deleted_session(kept).await, "{kept}");
    }
    assert!(rig.store.map("s-busy").unwrap().contains_key("sessionId"));
    assert!(registry.forget_deleted_session("s-lead").await, "the Lead's row goes");
    assert!(rig.store.map("s-lead").is_none(), "with no tombstone");
}

/// What the registry keeps for one session (a cancellation mark and epoch, a removed Lead's row, the Lead's scope view and the
/// store's incarnation) goes when the session is deleted, and the other sessions keep theirs.
#[tokio::test]
async fn a_deleted_session_leaves_nothing_of_its_own_in_the_registry() {
    let rig = Rig::new();
    let registry = Arc::new(rig.registry());
    for id in ["s-gone", "s-kept"] {
        registry.set_cancelled(id, true);
        drop(registry.begin_cancellation(&[id.to_owned()]));
        registry.lock().lead_rows.insert(id.to_owned(), None);
    }

    registry.forget_deleted_session("s-gone").await;

    assert_eq!(*rig.store.forgotten.lock().unwrap(), ["s-gone"]);
    let cancelled = registry.cancelled.lock().unwrap().iter().cloned().collect::<Vec<_>>();
    assert_eq!(cancelled, ["s-kept"]);
    let st = registry.lock();
    assert_eq!(st.epochs.keys().collect::<Vec<_>>(), ["s-kept"]);
    assert_eq!(st.lead_rows.keys().collect::<Vec<_>>(), ["s-kept"]);
}

/// A Lead deleted while the Lead index could not be read leaves no tombstone once the removal is written, and the row does not come back
/// when the index is read later.
#[tokio::test]
async fn a_deleted_lead_stays_deleted_when_the_index_was_unreadable_at_the_delete() {
    let rig = Rig::new();
    rig.store.write("s-lead", Some(worker_row("s-lead", "lead", json!({ "agent": "lead" }))));
    rig.store.fail_leads.store(true, Ordering::SeqCst);
    let registry = rig.registry();
    assert!(registry.forget_deleted_session("s-lead").await);
    rig.store.fail_leads.store(false, Ordering::SeqCst);
    registry.reload().await.unwrap();
    assert!(registry.lock().lead_rows.get("s-lead").is_none_or(Option::is_none), "the deleted Lead's row is not read back");
    assert!(rig.store.leads.lock().unwrap().is_empty());
}

/// A Lead that unloads lets go of its scope view of its agents; another Lead's stays, and the read makes it again.
#[tokio::test]
async fn an_unloaded_leads_scope_view_is_released_and_made_again_by_the_next_read() {
    let rig = Rig::new();
    let registry = rig.registry();
    let now = registry.now();
    for id in ["lead-a", "lead-b"] {
        registry.lock().rows(&lead(id), now);
    }
    assert_eq!(registry.lock().views.get_mut().scopes_held(), 2);
    registry.forget_scope("lead-a");
    assert_eq!(registry.lock().views.get_mut().scopes_held(), 1);
    registry.lock().rows(&lead("lead-a"), now);
    assert_eq!(registry.lock().views.get_mut().scopes_held(), 2);
}

/// A session deleted while the daemon runs: Node's purge hook forgets it (`agent-tool.mjs:347`, `gone-rows.mjs:214`), its
/// index file keeps the working row and the owed restart failure, and every later listing shows them
/// (`store-agent-worker-rows.mjs` `projectChildWorkerRow` over a null header); the settled row leaves as a tombstone, and
/// the deleted Lead's pool row leaves at once (`forgetLeadSession`). The core's index lists no row of a deleted session, so
/// the registry keeps the rows Node keeps and removes the Lead row it keeps too.
#[tokio::test]
async fn a_session_deleted_while_the_daemon_runs_keeps_the_rows_node_keeps() {
    let rig = Rig::new();
    // `isUnnotifiedRestartFailure`: failed by the process restart, its owner not told yet.
    let owed = json!({ "status": "failed", "failureReason": "process-restart" });
    for (id, tag, extra) in [
        ("s-done", "done", json!({ "cwd": "/w" })),
        ("s-busy", "busy", json!({ "status": "running" })),
        ("s-lead", "lead", json!({ "agent": "lead" })),
        ("s-owed", "owed", owed),
    ] {
        rig.store.write(id, Some(worker_row(id, tag, extra)));
    }
    let registry = rig.registry();
    let row_of = |(agents, leads): &(Value, Value), id: &str| {
        let rows = agents["workers"].as_array().unwrap().iter().chain(leads["workers"].as_array().unwrap());
        rows.filter(|row| row["sessionId"] == id).cloned().collect::<Vec<Value>>()
    };
    let before = registry.pool_index().await.unwrap();
    let kept: Vec<(&str, Vec<Value>)> = ["s-busy", "s-owed"].into_iter().map(|id| (id, row_of(&before, id))).collect();
    for (id, rows) in &kept {
        assert_eq!(rows.len(), 1, "{id} is listed before the delete");
    }
    assert_eq!(row_of(&before, "s-lead").len(), 1, "the Lead row is listed before the delete");
    // The delete: the index drops every row of the deleted sessions.
    rig.store.maps.lock().unwrap().clear();
    rig.store.touch_sessions();
    assert!(registry.forget_deleted_session("s-done").await, "the settled row goes");
    for (id, _) in &kept {
        assert!(!registry.forget_deleted_session(id).await, "{id} stays");
    }
    assert!(registry.forget_deleted_session("s-lead").await, "the Lead row goes");
    assert!(!WorkerStore::kept(&*rig.store, "s-lead"), "and is not kept apart from the index");
    for listing in 0..2 {
        let after = registry.pool_index().await.unwrap();
        for (id, rows) in &kept {
            assert_eq!(&row_of(&after, id), rows, "listing {listing}: {id} as before the delete");
        }
        assert_eq!(row_of(&after, "s-lead"), Vec::<Value>::new(), "listing {listing}: the Lead row is gone");
        assert_eq!(row_of(&after, "s-done"), Vec::<Value>::new(), "listing {listing}: the settled row is gone");
        let tombstones = after.0["tombstones"].as_array().unwrap();
        assert_eq!(tombstones.iter().filter(|t| t["tag"] == "done").count(), 1, "listing {listing}: its tombstone: {tombstones:?}");
    }
}

/// The index keeps the row of a worker or a Lead long after its last turn, and the tombstones of a week: a pool listing copies
/// only the rows it can show and the tombstones of their tags, however many the index holds, and normalises none again.
#[tokio::test]
async fn a_pool_listing_copies_only_the_rows_it_can_show() {
    use mixdog_core_agents::agents::Shown;
    const ENDED: usize = 40;
    let rig = Rig::new();
    let old = at(NOW - 2 * HOUR);
    let ended = |extra: Value| {
        let mut row = obj(json!({ "status": "completed", "finishedAt": old, "updatedAt": old }));
        row.extend(obj(extra));
        Value::Object(row)
    };
    let reaped = |tag: &str| Some(obj(json!({ "tombstone": tombstone(tag, &old, json!({})) })));
    for n in 0..ENDED {
        rig.store.write(&format!("s-old-{n}"), Some(worker_row(&format!("s-old-{n}"), &format!("old-{n}"), ended(json!({})))));
        rig.store.write(&format!("s-lead-{n}"), Some(worker_row(&format!("s-lead-{n}"), "lead", ended(json!({ "agent": "lead" })))));
        rig.store.write(&format!("s-gone-{n}"), reaped(&format!("gone-{n}")));
    }
    rig.store.write("s-busy", Some(worker_row("s-busy", "busy", json!({ "status": "running" }))));
    rig.store.write("s-resumed", Some(worker_row("s-resumed", "resumed", ended(json!({})))));
    rig.store.write("s-before", reaped("busy"));
    let registry = rig.registry();
    let (workers, leads) = registry.pool_index().await.unwrap();
    let count = |index: &Value, rows: &str| index[rows].as_array().unwrap().len();
    assert_eq!(
        (count(&workers, "workers"), count(&workers, "tombstones"), count(&leads, "workers")),
        (ENDED + 2, ENDED + 1, ENDED),
        "the index holds them all"
    );

    let before = rows::work::counts();
    let shown = || Arc::new(Shown::new(HashSet::from(["s-resumed".to_owned()]), NOW as f64));
    let (workers, leads) = registry.shown_pool_index(&shown).await.unwrap();
    let after = rows::work::counts();
    let mut listed: Vec<&str> = workers["workers"].as_array().unwrap().iter().map(|row| row["sessionId"].as_str().unwrap()).collect();
    listed.sort_unstable();
    assert_eq!(listed, ["s-busy", "s-resumed"]);
    assert_eq!(workers["tombstones"].as_array().unwrap().iter().map(|row| row["tag"].clone()).collect::<Vec<_>>(), [json!("busy")]);
    assert_eq!(leads["workers"], json!([]));
    assert_eq!(
        (after.rows_copied - before.rows_copied, after.tombstones_copied - before.tombstones_copied, after.rows_normalized - before.rows_normalized),
        (2, 1, 0)
    );
}

/// What runs is read with the rows, under the registry's lock: an agent whose end is written while a listing waits for that lock
/// is not listed by a reading of what ran before it.
#[tokio::test]
async fn a_pool_listing_reads_what_runs_with_its_rows() {
    use mixdog_core_agents::agents::Shown;
    let rig = Rig::new();
    rig.store.write("s-busy", Some(worker_row("s-busy", "busy", json!({ "status": "running" }))));
    let registry = rig.registry();
    let between = std::sync::atomic::AtomicUsize::new(0);
    let shown = || {
        between.fetch_add(usize::from(registry.state.try_lock().is_ok()), Ordering::SeqCst);
        Arc::new(Shown::new(HashSet::from(["s-busy".to_owned()]), NOW as f64))
    };
    let (workers, _) = registry.shown_pool_index(&shown).await.unwrap();
    assert_eq!(workers["workers"].as_array().unwrap().len(), 1);
    assert_eq!(between.load(Ordering::SeqCst), 0, "a row could be written between the reading of what runs and of the rows");
}

/// Kept rows live in memory once loaded, and the table loses a kept map once it holds only a tombstone past the TTL, or one
/// beyond the newest [`MAX_TAG_TOMBSTONES`] (`worker-rows.mjs:7,96-102`: Node's index file is rewritten with only those).
#[tokio::test]
async fn expired_and_surplus_kept_tombstones_leave_the_kept_table() {
    let rig = Rig::new();
    let max = super::super::rows::MAX_TAG_TOMBSTONES;
    let tombstone = |n: usize, reaped: i64| {
        obj(json!({ "tag": format!("t{n}"), "tombstone": { "tag": format!("t{n}"), "reapedAt": at(reaped), "ownerSessionId": "lead-a" } }))
    };
    // One past the TTL, then MAX + 1 live ones, the oldest of which is beyond the cap.
    rig.store.keep("s-expired", Some(tombstone(0, NOW - super::super::rows::TAG_TOMBSTONE_TTL_MS as i64 - 1)));
    for n in 1..=max + 1 {
        rig.store.keep(&format!("s-{n}"), Some(tombstone(n, NOW - n as i64 * 1000)));
    }
    let kept = || rig.store.kept.lock().unwrap().iter().map(|(id, _)| id.clone()).collect::<HashSet<String>>();
    assert_eq!(kept().len(), max + 2);
    rig.registry().refresh_tags_from_sessions(false, &lead("lead-a")).await.unwrap();
    let left = kept();
    assert_eq!(left.len(), max, "the table shrank");
    assert!(!left.contains("s-expired") && !left.contains(&format!("s-{}", max + 1)), "the expired one and the oldest beyond the cap left");
}

/// A session the store does not hold has no row to move, and an agent row is not a Lead row.
#[tokio::test]
async fn only_an_existing_lead_row_moves() {
    let rig = Rig::new();
    rig.store.headers.lock().unwrap().insert("s-agent".into(), obj(json!({ "worker": worker_row("s-agent", "tag-a", json!({ "cwd": "/old" })) })));
    let registry = rig.registry();
    assert!(registry.update_lead_worker_cwd("s-agent", "/new").await);
    assert!(registry.update_lead_worker_cwd("s-absent", "/new").await);
    assert!(rig.store.map("s-agent").is_none() && rig.store.map("s-absent").is_none());
}
