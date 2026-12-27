//! Listings, lookups and tombstones: what a delete, a reap and an unload leave in the registry.

use super::*;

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
