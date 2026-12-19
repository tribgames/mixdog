//! Scans and reads: tombstones in a scan, kept reads over the clock, and the tag facts a pass reads.

use super::*;

/// `tombstones.test.mjs` "scan decisions match the previous implementation": a tombstone
/// blocks a session created before the reap unless a row it admits proves a later turn; a
/// legacy tombstone, once its owner is resolved and it is consumed, blocks nothing.
#[tokio::test]
async fn a_tombstone_blocks_a_scan_of_its_reaped_session_only() {
    let (rig, checks) = tombstone_rig();
    let registry = rig.registry();
    registry.reload().await.unwrap();
    let initial = [true, false, true, false, true, true, false, false, false, true, true, false, false, false];
    assert_eq!(decisions(&registry, &checks), initial);

    registry.resolve_tombstone_owners().await;
    assert_eq!(decisions(&registry, &checks), initial, "the recovered owner keeps it blocked");
    let legacy = registry.tag_tombstone_for_tag("legacy", &Scope::default()).expect("legacy tombstone");
    assert_eq!(legacy.owner.parent_session_id, "lead-a", "recovered from its one session");
    registry.consume_tag_tombstone(&legacy);
    assert!(!decisions(&registry, &checks)[4]);
    assert!(rig.store.map("s-legacy").is_none(), "nothing is left on the session");

    // A turn stamped after the reap is new work again.
    let mut turned = checks.clone();
    turned[0].0.insert("turnStartedAt".into(), json!(at(NOW + 1000)));
    assert!(!decisions(&registry, &turned)[0]);
}

/// `decisions.md` "Node daemon hot paths found by profiling" 1: the agent status is recomputed on every session
/// activity change, and each recompute keyed every tombstone and tested every row again. With the worker index
/// unchanged a recompute does no per-tombstone and no per-row work; a write to the index is seen at once.
#[tokio::test]
async fn a_status_recompute_over_an_unchanged_index_visits_no_row_and_no_tombstone() {
    let (rig, _) = tombstone_rig();
    crowd(&rig, 40);
    let registry = rig.registry();
    let scope = lead("lead-a");
    let recompute = || async {
        registry.refresh_tags_from_sessions(false, &scope).await.unwrap();
        (registry.session_entries(false, &scope).await, registry.read_worker_rows(&scope).unwrap(), registry.read_all_tag_tombstones())
    };

    let first = recompute().await;
    assert!(first.1.len() >= 40 && first.2.len() >= 40, "the index holds what the test counts: {} rows, {} tombstones", first.1.len(), first.2.len());
    let warmed = view_counts();
    assert!(warmed.rows_normalized > 0 && warmed.tombstones_normalized > 0 && warmed.tombstones_keyed > 0 && warmed.rows_tested > 0, "{warmed:?}");
    for pass in 0..4 {
        assert_eq!(recompute().await, first, "pass {pass} answers what the first did");
    }
    assert_eq!(view_counts(), warmed, "four recomputes of an unchanged index did per-row or per-tombstone work");

    // A write is seen by the next read, and costs one rebuild, not one per read.
    registry.mark_released(&["s-crowd-0".into()]);
    let released = |registry: &AgentRegistry| {
        let st = registry.lock();
        st.rows(&scope, registry.now()).iter().find(|r| r["tag"] == "c0").map(|r| r.get("released").cloned())
    };
    assert_eq!(released(&registry), Some(Some(json!(true))));
    let rebuilt = view_counts();
    assert!(rebuilt.rows_normalized > warmed.rows_normalized);
    for _ in 0..3 {
        assert_eq!(released(&registry), Some(Some(json!(true))));
    }
    assert_eq!(view_counts(), rebuilt);
}

/// Reads that keep their answer while the index is unchanged still change with the clock exactly where a read
/// that keeps nothing does: a tombstone and a release marker end at the TTL, a tombstone stamped in the future
/// reads as now, and the clock going back reads as it did.
#[tokio::test]
async fn the_kept_reads_follow_the_clock_as_a_read_that_keeps_nothing_does() {
    let (rig, _) = tombstone_rig();
    crowd(&rig, 3);
    let future = obj(json!({ "tombstone": tombstone("fut", &at(NOW + 2 * HOUR), json!({})) }));
    rig.store.write("s-future", without_row(&future));
    let mut released = worker_row("s-released", "rel", json!({ "createdAt": at(NOW - 3 * HOUR) }));
    released.insert("releasedAt".into(), json!(at(NOW - 2 * DAY)));
    rig.store.write("s-released", Some(released));
    let kept = rig.registry();
    kept.reload().await.unwrap();
    kept.resolve_tombstone_owners().await;

    let ttl = TAG_TOMBSTONE_TTL_MS as i64;
    // The reaps are at NOW - 1h and the marker at NOW - 2d: they end at NOW + ttl - 1h and NOW + ttl - 2d.
    let offsets = [0, 1, HOUR, 3 * HOUR, ttl - 2 * DAY, ttl - 2 * DAY + 1, ttl - HOUR, ttl - HOUR + 1, ttl + 1, ttl + DAY, 0, ttl - HOUR];
    for offset in offsets {
        rig.clock.0.store(NOW + offset, Ordering::SeqCst);
        let fresh = rig.registry();
        fresh.reload().await.unwrap();
        fresh.resolve_tombstone_owners().await;
        let (have, want) = (index_reads(&kept), index_reads(&fresh));
        assert_eq!(have.0, want.0, "rows at +{offset}");
        assert_eq!(have.1, want.1, "all rows at +{offset}");
        assert_eq!(have.2, want.2, "stored tombstones at +{offset}");
        assert_eq!(have.3, want.3, "tombstones at +{offset}");
    }
}

#[tokio::test]
async fn the_kept_reads_equal_a_fresh_computation_at_every_ms_around_each_expiry() {
    let (rig, _) = tombstone_rig();
    crowd(&rig, 2);
    let future_at = NOW + 2 * HOUR;
    let future = obj(json!({ "tombstone": tombstone("fut", &at(future_at), json!({})) }));
    rig.store.write("s-future", without_row(&future));
    // A legacy (owner-less) tombstone stamped in the future reads as `now`, so its identity moves with the clock, and the one
    // session that can have been its owner is found only from the instant that session exists at the tombstone's time.
    let created_at = NOW + HOUR;
    let owner = session("s-fut-legacy", "futleg", &at(created_at), json!({}));
    rig.store.sessions.lock().unwrap().push(owner);
    rig.store.touch_sessions();
    let legacy = json!({ "parentSessionId": null, "ownerSessionId": null });
    let future_legacy = obj(json!({ "tombstone": tombstone("futleg", &at(future_at), legacy) }));
    rig.store.write("s-fut-legacy", without_row(&future_legacy));
    let mut released = worker_row("s-released", "rel", json!({ "createdAt": at(NOW - 3 * HOUR) }));
    released.insert("releasedAt".into(), json!(at(NOW - 2 * DAY)));
    rig.store.write("s-released", Some(released));
    let kept = rig.registry();
    kept.reload().await.unwrap();
    kept.resolve_tombstone_owners().await;

    let ttl = TAG_TOMBSTONE_TTL_MS as i64;
    let (reap_end, marker_end) = (NOW - HOUR + ttl, NOW - 2 * DAY + ttl);
    let scope = lead("lead-a");
    let reads = |registry: &AgentRegistry| {
        let scoped: Vec<Row> = registry.lock().rows(&scope, registry.now()).iter().cloned().collect();
        (index_reads(registry), scoped)
    };
    let tags = |rows: &[Row]| rows.iter().map(|r| clean(r.get("tag"))).collect::<Vec<_>>();
    let mut instants: Vec<i64> = [reap_end, marker_end, future_at, created_at, NOW].into_iter().flat_map(|b| (-2..=2).map(move |d| b + d)).collect();
    instants.sort_unstable();
    let back: Vec<i64> = instants.iter().rev().copied().collect();
    for now in instants.into_iter().chain(back) {
        rig.clock.0.store(now, Ordering::SeqCst);
        let fresh = rig.registry();
        fresh.reload().await.unwrap();
        // A read made before the owners of this instant are resolved is kept, and the resolve must invalidate it (`owners` is
        // an input of `tombstones`): each refresh of the kept registry resolves the owners again, as the registry's own does.
        let _ = reads(&kept);
        kept.resolve_tombstone_owners().await;
        fresh.resolve_tombstone_owners().await;
        assert_eq!(reads(&kept), reads(&fresh), "at {now}");
        let (index, scoped) = reads(&kept);
        let future_legacy = index.3.iter().find(|t| t["tag"] == "futleg").expect("the future-stamped legacy tombstone is read at every instant");
        assert_eq!(rows::stamp_ms(future_legacy.get("reapedAt")) as i64, now.min(future_at), "a tombstone stamped in the future reads as now, at {now}");
        assert_eq!(clean(future_legacy.get("ownerSessionId")) == "lead-a", now >= created_at, "legacy owner recovered at {now}");
        // The boundaries are real: a tombstone is read through its last instant and not after, and the row it blocked
        // (r3, created before the reap) is work again only once the tombstone ended.
        assert_eq!(index.3.iter().any(|t| t["tag"] == "r3"), now <= reap_end, "r3 tombstone at {now}");
        assert_eq!(tags(&scoped).contains(&"r3".to_owned()), now > reap_end, "r3 row at {now}");
        assert_eq!(index.1.iter().any(|r| r["tag"] == "rel" && r.get("released") == Some(&json!(true))), now <= marker_end, "release marker at {now}");
    }
}

/// An agent tool call's scan of the sessions reads only the open ones from the index; a listing that needs the closed ones
/// still reads them all.
#[tokio::test]
async fn a_scan_of_the_sessions_reads_only_the_open_ones_from_the_index() {
    let rig = Rig::new();
    let shut = json!({ "closed": true });
    rig.store.sessions.lock().unwrap().push(session("sess_open", "open", &at(NOW - HOUR), json!({})));
    rig.store.sessions.lock().unwrap().push(session("sess_shut", "shut", &at(NOW - HOUR), shut));
    rig.store.touch_sessions();
    let registry = rig.registry();
    registry.refresh_tags_from_sessions(true, &lead("lead-a")).await.unwrap();
    assert_eq!(registry.tag_session("open").as_deref(), Some("sess_open"), "the scan binds the open session's tag");
    assert_eq!(registry.tag_session("shut"), None);
    assert_eq!(rig.store.listings.load(Ordering::SeqCst), 0, "the scan read no listing of the closed sessions");
    assert_eq!(registry.descendants("lead-a").await.unwrap(), ["sess_open", "sess_shut"]);
    assert_eq!(rig.store.listings.load(Ordering::SeqCst), 1);
}

/// Hot path 2: whether a session is at work is answered from memory. No bookkeeping pass of the registry reads a
/// session's record (a busy worker's whole log) from the store.
#[tokio::test]
async fn a_bookkeeping_pass_over_running_rows_reads_no_session_record() {
    let rig = Rig::new();
    let created = at(NOW - HOUR);
    for i in 0..6 {
        let id = format!("s-run-{i}");
        let row = worker_row(&id, &format!("r{i}"), json!({ "status": "running", "stage": "streaming", "createdAt": created, "updatedAt": created }));
        rig.store.write(&id, Some(row));
        let header = obj(
            json!({ "agentTag": format!("r{i}"), "parentSessionId": "lead-a", "ownerSessionId": "lead-a", "agent": "worker", "status": "running", "createdAt": created }),
        );
        rig.live.headers.lock().unwrap().insert(id, header);
    }
    let registry = rig.registry();
    let scope = lead("lead-a");
    for _ in 0..3 {
        registry.refresh_tags_from_sessions(true, &scope).await.unwrap();
        assert_eq!(registry.session_entries(true, &scope).await.len(), 6);
        assert!(registry.read_worker_rows(&scope).unwrap().len() >= 6);
    }
    assert_eq!(rig.store.header_reads.load(Ordering::SeqCst), 0, "a pass loaded a session's record");
}

/// The tag facts of a loaded session point at its published header instead of keeping a copy of it (a worker's header carries
/// its whole tool list), and neither they nor the stamp keep it alive: once the session leaves memory its header is freed,
/// with no pass of the registry in between.
#[tokio::test]
async fn the_tag_facts_share_a_loaded_header_and_keep_none_of_it_after_unload() {
    let rig = Rig::new();
    let tools = json!([{ "name": "read", "description": "d".repeat(4096), "inputSchema": { "type": "object" } }]);
    let header = session("s-a", "ta", &at(NOW - HOUR), json!({ "tools": tools }));
    rig.live.headers.lock().unwrap().insert("s-a".into(), header.clone());
    let registry = rig.registry();
    registry.bind_tag("ta", &session_facts(&header), &at(NOW)).await;
    let published = rig.live.published("s-a").expect("loaded");
    {
        let st = registry.lock();
        let now = registry.now();
        let pass = registry.tag_pass(&st, now);
        let facts = registry.facts_of(&st, &pass, "ta", "s-a", now);
        assert!(Arc::ptr_eq(facts.session.as_ref().expect("the loaded session"), &published), "the facts copied the header");
    }
    assert_eq!(Arc::strong_count(&published), 2, "the registry holds the published header");
    let kept = Arc::downgrade(&published);
    drop(published);
    rig.live.unload("s-a");
    assert!(kept.upgrade().is_none(), "the registry kept an unloaded session's header alive");
}

/// A cancelled session reads `cancelled` through a copy of its header made for the read only: once the session leaves memory
/// nothing of its header, the overlaid copy included, is left in the registry.
#[tokio::test]
async fn a_cancelled_session_leaves_no_header_copy_after_unload() {
    let rig = Rig::new();
    let tools = json!([{ "name": "read", "description": "d".repeat(4096) }]);
    let header = session("s-c", "tc", &at(NOW - HOUR), json!({ "tools": tools, "status": "running" }));
    rig.live.headers.lock().unwrap().insert("s-c".into(), header.clone());
    let registry = rig.registry();
    registry.bind_tag("tc", &session_facts(&header), &at(NOW)).await;
    registry.set_cancelled("s-c", true);
    let read = {
        let st = registry.lock();
        let now = registry.now();
        let pass = registry.tag_pass(&st, now);
        let facts = registry.facts_of(&st, &pass, "tc", "s-c", now);
        facts.session.expect("the loaded session")
    };
    assert_eq!(read["status"], json!("cancelled"));
    let copy = Arc::downgrade(&read);
    drop(read);
    assert!(copy.upgrade().is_none(), "the registry kept the overlaid copy of the header");
    let published = Arc::downgrade(&rig.live.published("s-c").expect("loaded"));
    rig.live.unload("s-c");
    assert!(published.upgrade().is_none(), "the registry kept a cancelled session's header alive");
    // Read again while loaded, it still reads cancelled: the overlay comes from the header, not from a kept copy.
    rig.live.headers.lock().unwrap().insert("s-c".into(), header);
    let st = registry.lock();
    let now = registry.now();
    let pass = registry.tag_pass(&st, now);
    assert_eq!(registry.facts_of(&st, &pass, "tc", "s-c", now).session.expect("loaded")["status"], json!("cancelled"));
}

/// The tag facts ask the directory once: a session it has no header of is read from the index alone, so a session that
/// loads meanwhile is never copied from its live header into facts kept as an index row.
#[tokio::test]
async fn the_tag_facts_of_a_session_not_loaded_read_only_the_index() {
    let rig = Rig::new();
    let header = session("s-r", "tr", &at(NOW - HOUR), json!({}));
    let registry = AgentRegistry::new(rig.store.clone(), Arc::new(LoadsMeanwhile(header.clone())), Arc::new(Hour), rig.clock.clone());
    registry.bind_tag("tr", &session_facts(&header), &at(NOW)).await;
    let st = registry.lock();
    let now = registry.now();
    let pass = registry.tag_pass(&st, now);
    assert!(registry.facts_of(&st, &pass, "tr", "s-r", now).session.is_none(), "the facts copied a live header the directory did not publish");
}

/// A pass reads a tag's facts once: a header the session publishes during the pass, with the one the pass read freed by
/// everyone else, changes neither what the pass selects nor the rows it answers; the reading goes when the pass ends.
#[tokio::test]
async fn a_tag_pass_answers_from_its_one_reading() {
    let rig = Rig::new();
    let header = session("s-p", "tp", &at(NOW - HOUR), json!({}));
    rig.live.headers.lock().unwrap().insert("s-p".into(), header.clone());
    let registry = rig.registry();
    registry.bind_tag("tp", &session_facts(&header), &at(NOW)).await;
    // A first pass keeps the facts; the second takes them from the published header.
    {
        let st = registry.lock();
        drop(registry.tag_pass(&st, registry.now()));
    }
    let read = Arc::downgrade(&rig.live.published("s-p").expect("loaded"));
    let st = registry.lock();
    let now = registry.now();
    let pass = registry.tag_pass(&st, now);
    let mut moved = header.clone();
    moved.insert("status".into(), json!("running"));
    rig.live.headers.lock().unwrap().insert("s-p".into(), moved);
    let newer = rig.live.published("s-p").expect("loaded");
    assert!(!Arc::ptr_eq(&newer, &read.upgrade().expect("the pass holds its reading")), "a new header is published");
    let facts = registry.facts_of(&st, &pass, "tp", "s-p", now);
    assert!(Arc::ptr_eq(facts.session.as_ref().expect("loaded"), &read.upgrade().expect("held")), "the pass read the session twice");
    drop(facts);
    drop(pass);
    drop(st);
    assert!(read.upgrade().is_none(), "the pass's reading outlived the pass");
}
