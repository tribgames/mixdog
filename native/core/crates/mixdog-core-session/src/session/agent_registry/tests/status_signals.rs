//! What a status signal costs, and deltas against a whole-index load.

use super::*;

/// The work of a status signal is what changed, not the size of the index: [`SIGNALS`] signals over an unchanged index stay within
/// what the loaded threads cost, while every re-read answers what it answered before.
// The body runs on the test's own thread (the counts are per thread); the session tasks run on the runtime's workers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_status_signal_over_an_unchanged_index_costs_what_the_loaded_threads_cost() {
    let crowd = crowd_rig().await;
    let first = signal(&crowd).await;
    assert_eq!(first[0].len(), 30, "the Lead's status lists its working agents");
    assert!(first[1..].iter().all(Vec::is_empty), "a worker has no agents of its own");
    {
        let st = crowd.core.registry.lock();
        let now = crowd.core.registry.now();
        assert_eq!(
            (old_all_rows(&st, now).len(), st.stored_tombstones(now).len()),
            (300, super::super::rows::MAX_TAG_TOMBSTONES.min(500)),
            "the data set is loaded"
        );
    }

    let (start, loads, visits) = (rows::work::counts().total(), rows::work::counts().reloads, rows::work::counts().rows_visited);
    let before = rows::work::counts();
    for n in 1..=SIGNALS {
        assert_eq!(signal(&crowd).await, first);
        let now = rows::work::counts();
        let visited = now.rows_visited - visits;
        assert_eq!(index_work(&now), index_work(&before), "{n} signal(s) over an unchanged index did work that follows what changed");
        // No thread reads the sessions behind its loaded tags again; the session records read are the Lead's staleness
        // check of its working rows.
        assert_eq!(now.tags_visited, before.tags_visited, "{n} signal(s) over an unchanged index read a tag's session again");
        let records = now.sessions_visited - before.sessions_visited;
        assert!(records <= n * VISITED_PER_SIGNAL, "{n} signal(s) over an unchanged index read {records} session records");
        assert!(visited <= n * VISITED_PER_SIGNAL, "{n} signal(s) over an unchanged index visited {visited} rows (at most {VISITED_PER_SIGNAL} each)");
        let spent = rows::work::counts().total() - start;
        assert!(spent <= n * signal_budget(), "{n} signal(s) over an unchanged index did {spent} operations (budget {} each)", signal_budget());
        let loaded = rows::work::counts().reloads - loads;
        assert!(loaded <= n * SIGNAL_LOADS, "{n} signal(s) loaded the index {loaded} times (at most {SIGNAL_LOADS} each)");
    }
    crowd.core.directory.shutdown().await;
}

/// [`SIGNALS`] single-row writes (one worker's stage change, each followed by its signal) stay within what the loaded threads
/// cost plus the write's own work, and the stage written is the stage read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_status_signal_after_a_single_row_write_costs_what_the_write_changed() {
    let crowd = crowd_rig().await;
    signal(&crowd).await;

    // Cycle over an odd slice smaller than SIGNALS so each written row is rewritten across alternating stages.
    let written_rows = &crowd.running[..5];
    let (start, loads, visits) = (rows::work::counts().total(), rows::work::counts().reloads, rows::work::counts().rows_visited);
    let before = rows::work::counts();
    for n in 1..=SIGNALS {
        let (session, tag) = &written_rows[n % written_rows.len()];
        let stage = if n % 2 == 0 { "streaming" } else { "tool_running" };
        crowd.core.registry.upsert_worker_row(session, tag, &obj(json!({ "status": "running", "stage": stage })));
        // The write reaches the index before the signal's loads read it, so each load reads the row written.
        crowd.core.written().await;
        let read = signal(&crowd).await;
        assert_eq!(read[0].len(), 30);
        let spent = rows::work::counts().total() - start;
        let budget = signal_budget() + WRITE_WORK + WRITE_READS;
        assert!(spent <= n * budget, "{n} write(s) did {spent} operations (budget {budget} each)");
        let written = index_work(&rows::work::counts()) - index_work(&before);
        assert!(written <= n * WRITE_WORK, "{n} write(s) did {written} operations that follow what changed (at most {WRITE_WORK} each)");
        let c = rows::work::counts();
        let reads = c.tags_visited + c.sessions_visited - before.tags_visited - before.sessions_visited;
        let most = VISITED_PER_SIGNAL + WRITE_READS;
        assert!(reads <= n * most, "{n} write(s) read {reads} session records (at most {most} each: the staleness check's and the written session's)");
        let visited = rows::work::counts().rows_visited - visits;
        assert!(visited <= n * VISITED_PER_SIGNAL, "{n} write(s) visited {visited} rows (at most {VISITED_PER_SIGNAL} each)");
        let loaded = rows::work::counts().reloads - loads;
        assert!(loaded <= n * SIGNAL_LOADS, "{n} write(s) loaded the index {loaded} times (at most {SIGNAL_LOADS} each)");
    }
    let registry = &crowd.core.registry;
    let st = registry.lock();
    let stages: Vec<String> = st.rows(&crowd.scopes[0], registry.now()).iter().filter(|r| r["status"] == "running").map(|r| clean(r.get("stage"))).collect();
    assert_eq!(stages.len(), 30);
    assert_eq!(stages.iter().filter(|s| *s == "streaming" || *s == "tool_running").count(), written_rows.len(), "{stages:?}");
    drop(st);
    crowd.core.directory.shutdown().await;
}

/// The worker index another connection (another process) committed is what the registry's next load shows, through the
/// product's store, and that load reads the one row written.
#[tokio::test]
async fn a_worker_row_another_connection_wrote_is_seen_by_the_next_load() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::up(dir.path()).await;
    let row = |status: &str| worker_row("sess_other", "o", json!({ "status": status }));
    for (id, status) in [("sess_other", "running"), ("sess_quiet", "completed")] {
        let mut header = obj(json!({ "createdAt": at(NOW - HOUR) }));
        header.insert("worker".into(), Value::Object(worker_row(id, id, json!({ "status": status }))));
        put_stored(&core, id, header).await;
    }
    let status = |core: &Core| core.registry.lock().map("sess_other").map(|m| m["status"].clone());
    core.registry.reload().await.unwrap();
    assert_eq!(status(&core), Some(json!("running")));

    core.index.set_worker_elsewhere("sess_other", Some(&row("failed")));
    let before = rows::work::counts();
    core.registry.reload().await.unwrap();
    assert_eq!(status(&core), Some(json!("failed")), "the other connection's commit is loaded");
    assert_eq!(rows::work::counts().maps_compared - before.maps_compared, 1, "the load compared the one row written");
    core.directory.shutdown().await;
}

/// Over the product's store, for a random sequence of this registry's writes, another connection's writes, new sessions
/// at every place in the index order, deletes and agent-only sessions' changes, a registry fed deltas holds, and reads, what
/// a registry that loads the whole index after every step holds and reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_registry_fed_deltas_holds_what_one_that_loads_the_whole_index_holds() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::up(dir.path()).await;
    let whole_store = Arc::new(Whole::new(core.workers.clone()));
    let whole = AgentRegistry::new(whole_store.clone(), core.directory.clone(), Arc::new(Hour), Arc::new(TestClock(AtomicI64::new(NOW))));
    let lead = core.start("op-lead", json!({})).await.as_str().to_owned();
    let owned = json!({ "parentSessionId": lead, "ownerSessionId": lead });
    let mut own: Vec<(Row, String)> = Vec::new();
    for i in 0..4 {
        let id = core.start(&format!("op-own-{i}"), json!({})).await.as_str().to_owned();
        let tag = format!("own{i}");
        own.push((session(&id, &tag, &at(NOW - HOUR), owned.clone()), tag));
    }
    // The sessions another process writes: (id, tag, created at, worker map, agent-only status).
    let mut foreign: Vec<(String, String, i64, Option<Row>, Option<String>)> = Vec::new();
    let header_of = |(id, tag, created, worker, agent): &(String, String, i64, Option<Row>, Option<String>)| {
        let mut header = session(id, tag, &at(*created), owned.clone());
        if let Some(status) = agent {
            header.insert("visibility".into(), json!("agent-only"));
            header.insert("status".into(), json!(status));
        }
        if let Some(worker) = worker {
            header.insert("worker".into(), Value::Object(worker.clone()));
        }
        header
    };
    let mut dice = Dice(0x5eed_1234);
    const STATUSES: [&str; 5] = ["running", "streaming", "completed", "failed", "idle"];
    for step in 0..160 {
        let status = *dice.pick(&STATUSES);
        let (session, tag) = dice.pick(&own).clone();
        let id = clean(session.get("id"));
        match dice.below(10) {
            // This process's writes: both registries make each (the same map, written twice), as each would alone.
            0 | 1 => {
                for registry in [&core.registry, &whole] {
                    registry.upsert_worker_row(&session, &tag, &obj(json!({ "status": status, "stage": status })));
                }
            }
            2 => {
                for registry in [&core.registry, &whole] {
                    registry.mark_released(std::slice::from_ref(&id));
                }
            }
            3 => {
                for registry in [&core.registry, &whole] {
                    registry.remove_worker_row(&id);
                }
            }
            // A forget reads the index first: each reads it as both held it, the whole one first with its write held back, so
            // neither reads the other's write, which lands whenever the store gets to it.
            4 => {
                whole_store.hold_writes();
                let whole_forgot = whole.forget_deleted_session(&id).await;
                let forgot = core.registry.forget_deleted_session(&id).await;
                whole_store.release_writes();
                assert_eq!(whole_forgot, forgot, "forget, step {step}");
            }
            5 | 6 if !foreign.is_empty() => {
                // Another process writes a worker map, or removes it.
                let at = dice.below(foreign.len());
                let (id, tag) = (foreign[at].0.clone(), foreign[at].1.clone());
                let map = (dice.below(4) != 0).then(|| {
                    let mut map = worker_row(&id, &tag, json!({ "status": status }));
                    map.extend(obj(owned.clone()));
                    if dice.below(3) == 0 {
                        map.insert("tombstone".into(), Value::Object(tombstone(&tag, &at_ms(NOW - HOUR - step as i64), owned.clone())));
                    }
                    map
                });
                core.index.set_worker_elsewhere(&id, map.as_ref());
                foreign[at].3 = map;
            }
            7 if !foreign.is_empty() => {
                // An agent-only session's record changes, or the session is deleted.
                let at = dice.below(foreign.len());
                if dice.below(3) == 0 {
                    core.index.mark_deleted(&foreign.remove(at).0).await.unwrap();
                } else {
                    foreign[at].4 = Some(status.to_owned());
                    put_stored(&core, &foreign[at].0.clone(), header_of(&foreign[at])).await;
                }
            }
            _ => {
                // A new session, created at any instant: its place may be anywhere in the index order.
                let id = format!("sess_new_{step}");
                let tag = format!("n{step}");
                let mut map = worker_row(&id, &tag, json!({ "status": status }));
                map.extend(obj(owned.clone()));
                let created = NOW - (dice.below(5) as i64) * HOUR;
                let entry = (id.clone(), tag, created, Some(map), (dice.below(2) == 0).then(|| status.to_owned()));
                put_stored(&core, &id, header_of(&entry)).await;
                foreign.push(entry);
            }
        }
        // Twice: a load may keep a map the index stopped listing, and that keep is written in turn.
        for _ in 0..2 {
            core.written().await;
            core.registry.reload().await.unwrap();
        }
        whole.reload().await.unwrap();
        assert_eq!(held(&core.registry), held(&whole), "what the registries hold, step {step}");
        assert_eq!(index_reads(&core.registry), index_reads(&whole), "what the registries read, step {step}");
    }
    core.directory.shutdown().await;
}

/// `hideSessions` / `revealSession` (`close-flow/hide-sessions.mjs`): an owner's close takes the agent's session and those
/// below it out of the lists (the archive flag every listing reads); a session used again is listed again, alone.
#[tokio::test]
async fn an_owner_close_hides_the_agents_sessions_and_a_reuse_lists_one_again() {
    use mixdog_agent::agent_tool::dispatch::CloseParts;
    use mixdog_agent::agent_tool::host::Sessions;

    use crate::session::SessionDirectory;

    struct Frozen;
    impl mixdog_agent::env::Clock for Frozen {
        fn now_ms(&self) -> i64 {
            NOW
        }
    }
    let rig = Rig::new();
    for (id, parent) in [("sess_w1", "lead"), ("sess_w2", "sess_w1")] {
        let tag = id.trim_start_matches("sess_");
        rig.store.sessions.lock().unwrap().push(session(id, tag, &at(NOW - HOUR), json!({ "parentSessionId": parent, "ownerSessionId": "lead" })));
        rig.store.write_row(id, Some(worker_row(id, tag, json!({ "parentSessionId": parent, "ownerSessionId": "lead" }))));
    }
    rig.store.touch_sessions();
    let srig = crate::session::testing::Rig::new();
    let directory = Arc::new(SessionDirectory::new(srig.deps()));
    let registry = Arc::new(AgentRegistry::new(rig.store.clone(), directory.clone(), Arc::new(Hour), rig.clock.clone()));
    let threads = Arc::new(Detaches::default());
    let sessions = AgentSessions::new(
        directory,
        threads.clone(),
        registry.clone(),
        Arc::new(Statusline::default()),
        rig.clock.clone(),
        Arc::new(ClosedShells::default()),
        Arc::new(mixdog_tools::fs::ReadState::default()),
    );
    let board = mixdog_agent::agent_tool::board::JobBoard::new(Arc::new(Frozen), None, None);
    let scope = lead("lead");
    registry.refresh_tags_from_sessions(false, &scope).await.unwrap();
    // The archive state as the authority resolves it over the headers the close left.
    let archived = |id: &str| {
        let header = threads.headers.lock().unwrap().get(id).and_then(|header| header.get("archivedAt").cloned());
        srig.archive.resolve(id, header.as_ref()).archived_at.map(|at| json!(at as i64))
    };

    let parts = CloseParts { registry: &*registry, sessions: &sessions, tasks: &board };
    let closed = mixdog_agent::agent_tool::dispatch::close_resolved(parts, "sess_w1", "w1", &scope, None, false).await.unwrap();
    assert!(closed.closed);
    assert_eq!((archived("sess_w1"), archived("sess_w2")), (Some(json!(NOW)), Some(json!(NOW))));

    sessions.reveal_session("sess_w1").await;
    assert_eq!((archived("sess_w1"), archived("sess_w2")), (None, Some(json!(NOW))));
}
