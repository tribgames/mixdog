//! The followed tail: units, ends and dividers every window holds alike.

use super::*;

/// What a positioned client is sent around compactions, with the production transcript: a turn's end as a unit of
/// its own record and no row beside the units; a compaction, in a turn or between turns, as a unit at its own record,
/// the divider alone; two compactions in a row as two units in their order; a window below the dividers that pages up
/// to the same units; and the same log after a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_positioned_client_holds_each_end_and_each_divider_as_a_unit_of_its_own() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let counter = Arc::new(std::sync::atomic::AtomicU64::new(0));
    rig.set_script(Arc::new(move |run| {
        let counter = counter.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let text = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(text) => text.clone(),
                mixdog_protocol::PromptContent::Parts(_) => String::new(),
            };
            let n = |counter: &std::sync::atomic::AtomicU64| counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let commit = |iid: String, role: &str, body: Value| ItemCommit {
                iid: ItemId::from(iid),
                role: Some(role.into()),
                model: true,
                visible: true,
                body,
                prompt: None,
            };
            let tool = |id: String| async move {
                let call = json!({ "id": id.clone(), "name": "read", "arguments": { "path": format!("{id}.rs") } });
                (
                    json!({ "role": "assistant", "content": "", "toolCalls": [call], "meta": { "transcript": { "at": 1000 } } }),
                    json!({ "role": "tool", "toolCallId": id, "content": "ok" }),
                )
            };
            let squeeze = |k: u64| {
                let summary = json!({ "role": "user", "content": "[summary] earlier work" });
                super::super::run::Compaction {
                    replacement: vec![(ItemId::from(format!("sum{k}")), summary)],
                    at: 8_000 + k as i64,
                    dropped_count: 2,
                    dropped: None,
                }
            };
            if text.starts_with("auto") {
                run.port.compacted(squeeze(n(&counter))).await.expect("compacted");
                let k = n(&counter);
                let streamed = ThreadItem::AgentMessage {
                    id: ItemId::from(format!("say{k}")),
                    text: mixdog_protocol::MaybeBlob::Inline(String::new()),
                    meta: mixdog_protocol::ItemMeta::default(),
                    imported_tool_runs: Vec::new(),
                };
                run.port.item_started(streamed).await.expect("started");
                run.port.delta(ItemId::from(format!("say{k}")), "looking".into()).await.expect("delta");
                run.port.text_settled(ItemId::from(format!("say{k}"))).await.expect("settled");
                let (call, result) = tool(format!("c{k}")).await;
                let mut call = call;
                call["content"] = json!("looking");
                run.port.commit_item(commit(format!("say{k}"), "assistant", call)).await.expect("call");
                run.port.commit_item(commit(format!("res{k}"), "tool", result)).await.expect("result");
                run.port.compacted(squeeze(n(&counter))).await.expect("first of two");
                run.port.compacted(squeeze(n(&counter))).await.expect("second of two");
            }
            if text.starts_with("many") {
                for _ in 0..40 {
                    let k = n(&counter);
                    let (call, result) = tool(format!("c{k}")).await;
                    run.port.commit_item(commit(format!("call{k}"), "assistant", call)).await.expect("call");
                    run.port.commit_item(commit(format!("res{k}"), "tool", result)).await.expect("result");
                }
            }
            if text.starts_with("long") {
                for _ in 0..2 {
                    let k = n(&counter);
                    let (call, result) = tool(format!("c{k}")).await;
                    run.port.commit_item(commit(format!("call{k}"), "assistant", call)).await.expect("call");
                    run.port.commit_item(commit(format!("res{k}"), "tool", result)).await.expect("result");
                }
                let summary = json!({ "role": "user", "content": "[summary] earlier work" });
                let compaction = super::super::run::Compaction {
                    replacement: vec![(ItemId::from(format!("sum{}", n(&counter))), summary)],
                    at: 7_000,
                    dropped_count: 3,
                    dropped: None,
                };
                run.port.compacted(compaction).await.expect("compacted");
                // The pass's figures come after its record.
                run.port.compact_event(compact_event(499_000, 67_000)).await.expect("event");
                for _ in 0..2 {
                    let k = n(&counter);
                    let (call, result) = tool(format!("c{k}")).await;
                    run.port.commit_item(commit(format!("call{k}"), "assistant", call)).await.expect("call");
                    run.port.commit_item(commit(format!("res{k}"), "tool", result)).await.expect("result");
                }
            }
            let k = n(&counter);
            let body = json!({ "role": "assistant", "content": format!("re: {text}"), "meta": { "transcript": {
                "messageId": format!("m{k}"), "at": 2000 + k, "attemptId": format!("att{k}"),
                "completion": { "status": "done", "verb": "Completed", "elapsedMs": 1000, "checkpointId": format!("cp{k}") } } } });
            run.port.commit_item(commit(format!("reply{k}"), "assistant", body)).await.expect("reply");
            RunOutcome::Completed(Default::default())
        })
    }));
    let make = |store: Arc<dyn super::super::ThreadStore>| {
        let mut deps = rig.deps_parts(store);
        deps.transcript = Arc::new(super::super::testing::RecordTranscript::new());
        deps.feeds =
            Arc::new(super::super::store::CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
        SessionDirectory::new(Arc::new(deps))
    };
    let directory = make(store.clone());
    let handle = start_thread(&directory).await;
    turn(&handle, "one", "op-1").await;
    stored_rows(&handle, 1).await;
    let id = handle.id.clone();
    let (a, _feed_a, _sub_a, snapshot_a) = positioned_subscriber(&directory, &id, 1, "a").await;
    let mut live = vec![snapshot_a];
    turn(&handle, "long", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    live.extend(lane_frames(&a.drain_text_until(|frames| frames.iter().any(|frame| frame.contains("turn/completed"))).await));
    let snapshot: Vec<ItemId> = directory.model_context(&id).read().await.expect("context").into_iter().map(|(iid, _)| iid).collect();
    let summary = json!({ "role": "user", "content": "[summary] manual" });
    let compaction =
        super::super::run::Compaction { replacement: vec![(ItemId::from("msum".to_owned()), summary)], at: 9_000, dropped_count: 5, dropped: None };
    directory.commit_compaction(&id, snapshot, compaction, None).await.expect("manual compaction");
    turn(&handle, "three", "op-3").await;
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    live.extend(lane_frames(&a.drain_text_until(|frames| frames.iter().any(|frame| frame.contains("turn/completed"))).await));
    let (_b, _feed_b, _sub_b, again) = positioned_subscriber(&directory, &id, 2, "b").await;
    turn(&handle, "auto", "op-4").await;
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    live.extend(lane_frames(&a.drain_text_until(|frames| frames.iter().any(|frame| frame.contains("turn/completed"))).await));
    let (_d, _feed_d, _sub_d, after_auto) = positioned_subscriber(&directory, &id, 4, "d").await;
    turn(&handle, "many", "op-5").await;
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    live.extend(lane_frames(&a.drain_text_until(|frames| frames.iter().any(|frame| frame.contains("turn/completed"))).await));
    let (e, _feed_e, _sub_e, below) = positioned_subscriber(&directory, &id, 5, "e").await;
    let version = below["params"]["window"]["windowVersion"].as_u64().expect("a window version");
    let first = below["params"]["window"]["added"][0]["units"][0]["position"].clone();
    let up = json!({ "ranges": [{ "at": "retain", "id": "tail" }, { "at": "before", "position": first, "rows": 96 }], "followTail": true, "pinned": [] });
    let (_, paged) = window_set(&handle, &e, "e", version, "up", up).await;
    let reopened = make(store.clone());
    let (_c, _feed_c, _sub_c, restarted) = positioned_subscriber(&reopened, &id, 3, "c").await;

    // What the client was sent, folded in the order it came, is the log: every settled row a unit of its own occurrence.
    let mut held = HeldWindow::default();
    for frame in &live {
        held.apply(frame);
    }
    let log = at_fence(&handle, &a, &mut held, "after every turn").await;
    // No end and no divider is sent as a row beside the units, and none rides another record's unit.
    let sent_loose = |kind: &str| live.iter().any(|frame| frame["method"] == "item/completed" && frame["params"]["item"]["type"] == kind);
    assert!(!sent_loose("turnEnd") && !sent_loose("contextCompaction"), "{live:?}");
    let sent = serde_json::to_string(&live).expect("frames are JSON");
    for gone in ["dividersAfter", "shownAfter", "shownBefore", "shownPast"] {
        assert!(!sent.contains(gone), "`{gone}` is sent no more");
    }
    for snapshot in [&again, &after_auto, &below, &restarted] {
        let loose = snapshot["params"]["items"].as_array().cloned().unwrap_or_default();
        assert!(loose.iter().all(|item| item["type"] != "turnEnd" && item["type"] != "contextCompaction"), "{snapshot}");
    }
    // An end is the one row of its unit, at its own record: no reply of a turn shows one beside it.
    let ends: Vec<&Value> = log.iter().filter(|unit| unit_kinds(unit).iter().any(|kind| kind == "turnEnd")).collect();
    assert!(!ends.is_empty() && ends.iter().all(|unit| unit_kinds(unit) == ["turnEnd"]), "{ends:?}");
    // A divider is a unit at its compaction's record, the divider alone: the pass in the turn, the one between turns,
    // and the three of the turn that compacts before its reply and twice in a row after it.
    let dividers: Vec<&Value> = log.iter().filter(|unit| unit_kinds(unit).first().is_some_and(|kind| kind == "contextCompaction")).collect();
    assert_eq!(dividers.len(), 5, "{dividers:?}");
    for divider in &dividers {
        assert!(divider["position"].as_str().is_some_and(|position| position.starts_with("h1:0:divider:")), "{divider}");
        assert!(divider["items"][0]["meta"].get("detail").is_none_or(Value::is_null), "{divider}");
    }
    let times: Vec<i64> = dividers.iter().filter_map(|divider| divider["items"][0]["meta"]["at"].as_i64()).collect();
    assert!(times.windows(2).any(|pair| pair[1] == pair[0] + 1), "two compactions in a row stand in the order of their passes: {times:?}");
    // A window that starts below the dividers and pages up holds the same units as the log.
    let mut paged_up = HeldWindow::default();
    paged_up.apply(&below);
    paged_up.apply(&paged);
    assert_eq!(paged_up.differs_from(&log), None);
    // Reopened after a restart, the log reads the same and a snapshot holds its units: each turn's end is its record.
    let reloaded = reopened.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    assert_eq!(log_units(&reloaded).await, log);
    let mut restored = HeldWindow::default();
    restored.apply(&restarted);
    assert_eq!(restored.differs_from(&log), None);
}

/// One window that follows the tail from an empty thread on, compared with the log at every fence of every turn: a
/// reply and its turn's close, a divider before an end and an end before a divider, a first divider and two in a row,
/// a refusal's notice between the reply and the close, and a turn that did nothing. Each occurrence reaches the window
/// once, as a unit new to its tail, in the log's order; a running turn has no end, and the runtime names it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_followed_tail_is_the_log_at_every_fence_of_every_turn() {
    let mut world = Fenced::new().await;
    let handle = world.handle.clone();
    let (a, mut held) = positioned_window(&world.directory, &handle.id, 1, "a").await;
    assert!(at_fence(&handle, &a, &mut held, "an empty thread").await.is_empty());

    // A reply, then the close.
    let first = world.start("say pause").await;
    world.paused().await;
    let log = at_fence(&handle, &a, &mut held, "a reply of a running turn").await;
    assert_eq!(kinds_of(&log), ["userMessage", "agentMessage"]);
    assert_eq!(held.runtime["turnId"], json!(first), "the runtime names the running turn: {}", held.runtime);
    assert!(held.rows_of("turnEnd", &first).is_empty(), "a running turn has no end");
    world.resume();
    world.idle().await;
    let log = at_fence(&handle, &a, &mut held, "the turn closed").await;
    assert_eq!(kinds_of(&log), ["userMessage", "agentMessage", "turnEnd"]);
    assert_eq!(held.rows_of("turnEnd", &first).len(), 1);
    assert!(held.runtime.get("turnId").is_none(), "no turn runs: {}", held.runtime);

    // The first divider, before its turn's end.
    let seen = log.len();
    let second = world.start("compact pause say").await;
    world.paused().await;
    let log = at_fence(&handle, &a, &mut held, "a compaction in a running turn").await;
    assert_eq!(kinds_of(&log[seen..]), ["userMessage", "contextCompaction"]);
    assert!(held.rows_of("turnEnd", &second).is_empty(), "a turn that compacted and goes on has no end");
    assert_eq!(held.rows_of("turnEnd", &first).len(), 1);
    world.resume();
    world.idle().await;
    let log = at_fence(&handle, &a, &mut held, "the turn that compacted closed").await;
    assert_eq!(kinds_of(&log[seen..]), ["userMessage", "contextCompaction", "agentMessage", "turnEnd"]);

    // A divider after the end: a compaction between turns.
    let seen = log.len();
    world.compact_between_turns(9_000).await;
    let log = at_fence(&handle, &a, &mut held, "a compaction between turns").await;
    assert_eq!(kinds_of(&log[seen..]), ["contextCompaction"]);

    // Two dividers in a row.
    let seen = log.len();
    world.ran("compact compact pause say").await;
    let log = at_fence(&handle, &a, &mut held, "two compactions in a row").await;
    assert_eq!(kinds_of(&log[seen..]), ["userMessage", "contextCompaction", "contextCompaction", "agentMessage", "turnEnd"]);
    let times: Vec<i64> = log[seen + 1..seen + 3].iter().filter_map(|divider| divider["items"][0]["meta"]["at"].as_i64()).collect();
    assert!(times.len() == 2 && times[0] < times[1], "in the order of their passes: {times:?}");

    // A refusal's notice stands between the reply and the close, once.
    let seen = log.len();
    let refused = world.ran("say refuse").await;
    let log = at_fence(&handle, &a, &mut held, "a refused turn").await;
    assert_eq!(kinds_of(&log[seen..]), ["userMessage", "agentMessage", "statusRow", "turnEnd"]);
    assert_eq!(held.rows_of("statusRow", &refused).len(), 1, "the refusal is told once");

    // A turn that did nothing is marked with no end.
    let seen = log.len();
    let idle_turn = world.ran("nothing").await;
    let log = at_fence(&handle, &a, &mut held, "a turn that did nothing").await;
    assert_eq!(kinds_of(&log[seen..]), ["userMessage"]);
    assert!(held.rows_of("turnEnd", &idle_turn).is_empty());

    // Every occurrence was sent once, new to the tail, in the log's order; a divider at its compaction's own position,
    // the divider alone.
    assert_eq!(held.inserted, positions_of(&log));
    for divider in log.iter().filter(|unit| unit_kinds(unit) == ["contextCompaction"]) {
        assert!(divider["position"].as_str().is_some_and(|position| position.starts_with("h1:0:divider:")), "{divider}");
        assert!(divider["items"][0]["meta"].get("detail").is_none_or(Value::is_null), "{divider}");
    }
    assert!(!held.loose.iter().any(|item| item["type"] == "turnEnd" || item["type"] == "contextCompaction"), "{:?}", held.loose);
}

/// Two windows over one log: one follows the tail, the other let everything go, then holds two detached ranges, then
/// a third that overlaps the first, and at the end pages back to the tail. Each is the log at every fence, whatever
/// the other holds; a turn and a compaction meanwhile reach each by what it holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_windows_hold_the_log_through_trims_detached_and_overlapping_ranges_and_a_page_back() {
    let mut world = Fenced::new().await;
    let handle = world.handle.clone();
    for _ in 0..4 {
        world.ran("say call say").await;
    }
    let (a, mut held_a) = positioned_window(&world.directory, &handle.id, 1, "a").await;
    let (b, mut held_b) = positioned_window(&world.directory, &handle.id, 2, "b").await;
    let log = at_fence(&handle, &a, &mut held_a, "A attached").await;
    at_fence(&handle, &b, &mut held_b, "B attached").await;
    assert!(log.len() >= 16, "{}", log.len());

    // B trims to nothing.
    demand(&handle, &b, "b", &mut held_b, "trim", json!({ "ranges": [], "followTail": false, "pinned": [] })).await;
    assert!(held_b.units().is_empty() && !held_b.follows);
    world.ran("say").await;
    at_fence(&handle, &a, &mut held_a, "a turn under A's tail").await;
    at_fence(&handle, &b, &mut held_b, "a turn B holds nothing of").await;
    assert!(held_b.units().is_empty(), "a window that holds nothing is sent no unit");

    // Two detached ranges.
    let around = |at: usize| json!({ "at": "around", "position": log[at]["position"], "before": 1, "after": 1 });
    demand(&handle, &b, "b", &mut held_b, "detached", json!({ "ranges": [around(1), around(10)], "followTail": false, "pinned": [] })).await;
    at_fence(&handle, &b, &mut held_b, "two detached ranges").await;
    assert_eq!(held_b.ranges.len(), 2, "{:?}", held_b.ranges.keys());
    assert_eq!(held_b.units().len(), 6);

    // A third range that overlaps the first, the two kept.
    let kept: Vec<Value> = held_b.ranges.keys().map(|id| json!({ "at": "retain", "id": id })).collect();
    let overlapping = json!({ "ranges": [kept[0].clone(), kept[1].clone(), around(2)], "followTail": false, "pinned": [] });
    demand(&handle, &b, "b", &mut held_b, "overlapping", overlapping).await;
    at_fence(&handle, &b, &mut held_b, "an overlapping range").await;
    assert_eq!(held_b.ranges.len(), 3);

    // A compaction and a turn: A is sent the divider and the turn, B what its ranges hold of the change and no more.
    world.ran("compact say").await;
    let log = at_fence(&handle, &a, &mut held_a, "a compaction under A's tail").await;
    at_fence(&handle, &b, &mut held_b, "a compaction over B's ranges").await;
    assert!(held_b.units().iter().all(|unit| HeldWindow::ordinal(unit) <= HeldWindow::ordinal(&log[11])), "B holds nothing newer than its ranges");
    assert!(held_b.units().iter().any(|unit| unit.to_string().contains("\"archived\":true")), "the rows the compaction archived read so where B holds them");

    // B pages back to the tail and follows it again.
    demand(&handle, &b, "b", &mut held_b, "back", json!({ "ranges": [], "followTail": true, "pinned": [] })).await;
    at_fence(&handle, &b, &mut held_b, "B back at the tail").await;
    world.ran("say").await;
    let log = at_fence(&handle, &a, &mut held_a, "a last turn, A").await;
    at_fence(&handle, &b, &mut held_b, "a last turn, B").await;
    assert_eq!(held_a.units().last().copied(), log.last());
    assert_eq!(held_b.units().last().copied(), log.last());
}

/// After an unload and after a restart the log reads as it did, and a window attached then holds its units: each
/// turn's one end, each divider the divider alone, where they were.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_attached_after_an_unload_and_after_a_restart_holds_the_same_log() {
    let mut world = Fenced::new().await;
    let handle = world.handle.clone();
    let id = handle.id.clone();
    world.ran("say compact call say").await;
    world.compact_between_turns(9_000).await;
    world.ran("say refuse").await;
    let (a, mut held) = positioned_window(&world.directory, &id, 1, "a").await;
    let before = at_fence(&handle, &a, &mut held, "before the unload").await;
    let shown = |handle: &SessionHandle| -> Vec<Value> {
        handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .map(|item| json!({ "type": serde_json::to_value(item.as_ref()).expect("an item")["type"], "id": item.id().as_str() }))
            .collect()
    };
    let live_view = shown(&handle);
    drop(a);

    world.directory.release(&id).await;
    let (b, mut again) = positioned_window(&world.directory, &id, 2, "b").await;
    let reloaded = world.directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    let after = at_fence(&reloaded, &b, &mut again, "after the unload").await;
    assert_eq!(after, before, "the log reads the same after an unload");
    assert_eq!(shown(&reloaded), live_view, "the ordered view reads the same after an unload");

    let restarted = positioned_directory(&world.rig, world.store.clone());
    let (c, mut fresh) = positioned_window(&restarted, &id, 3, "c").await;
    let reopened = restarted.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    let after = at_fence(&reopened, &c, &mut fresh, "after a restart").await;
    assert_eq!(after, before, "the log reads the same after a restart");
    assert_eq!(shown(&reopened), live_view, "the ordered view reads the same after a restart");
    assert_eq!(kinds_of(&before).iter().filter(|kind| *kind == "turnEnd").count(), 2);
    assert_eq!(kinds_of(&before).iter().filter(|kind| *kind == "contextCompaction").count(), 2);
}

/// A demand whose read is held while a record is committed: the record is in the page the demand carries, or it is
/// sent behind the demand's fence, never both as two occurrences and never neither. The window that follows the tail
/// meanwhile is sent the record once the line reaches it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_committed_while_a_demands_read_is_delayed_reaches_each_window_once() {
    let counted: Arc<Mutex<Option<Arc<super::super::testing::CallCounted>>>> = Arc::default();
    let keep = counted.clone();
    let mut world = Fenced::over(move |store| {
        let wrapped = super::super::testing::CallCounted::paging(store);
        *lock(&keep) = Some(wrapped.clone());
        wrapped as Arc<dyn super::super::ThreadStore>
    })
    .await;
    let store = lock(&counted).clone().expect("the store is wrapped");
    let handle = world.handle.clone();
    world.ran("say say").await;
    let (a, mut held_a) = positioned_window(&world.directory, &handle.id, 1, "a").await;
    let (b, mut held_b) = positioned_window(&world.directory, &handle.id, 2, "b").await;
    at_fence(&handle, &a, &mut held_a, "A attached").await;
    at_fence(&handle, &b, &mut held_b, "B attached").await;
    demand(&handle, &b, "b", &mut held_b, "trim", json!({ "ranges": [], "followTail": false, "pinned": [] })).await;

    world.start("pause say pause").await;
    world.paused().await;
    at_fence(&handle, &a, &mut held_a, "the turn began").await;
    let mut read = store.hold("unit_page");
    {
        let asked = window_set(&handle, &b, "b", held_b.version, "tail", json!({ "ranges": [], "followTail": true, "pinned": [] }));
        tokio::pin!(asked);
        tokio::select! {
            _ = &mut asked => panic!("the demand was answered while its read was held"),
            () = read.entered("unit_page") => {}
        }
        // The reply is committed while the demand's read waits.
        world.resume();
        world.paused().await;
        read.release();
        let (frames, _) = asked.await;
        for frame in &frames {
            held_b.apply(frame);
        }
    }
    let log = at_fence(&handle, &a, &mut held_a, "the reply, for the window that followed the tail").await;
    at_fence(&handle, &b, &mut held_b, "the reply, for the window whose demand was read meanwhile").await;
    let reply = log.last().expect("the reply")["position"].clone();
    for (name, held) in [("A", &held_a), ("B", &held_b)] {
        assert_eq!(held.units().iter().filter(|unit| unit["position"] == reply).count(), 1, "{name} holds the reply once");
    }
    world.resume();
    world.idle().await;
    at_fence(&handle, &a, &mut held_a, "the turn closed, A").await;
    at_fence(&handle, &b, &mut held_b, "the turn closed, B").await;
}

/// A read that fails is not tried again. A demand whose read fails is refused and changes nothing: the window is as
/// it was, and what is committed afterwards reaches it. A read of occurrences already held that fails (the rows a
/// compaction archived) leaves every window holding nothing from its last fence on: each is told so, is sent no
/// later change across the hole, and holds the log again once it asks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_read_fails_its_demand_or_leaves_the_windows_holding_nothing() {
    let counted: Arc<Mutex<Option<Arc<super::super::testing::CallCounted>>>> = Arc::default();
    let keep = counted.clone();
    let mut world = Fenced::over(move |store| {
        let wrapped = super::super::testing::CallCounted::paging(store);
        *lock(&keep) = Some(wrapped.clone());
        wrapped as Arc<dyn super::super::ThreadStore>
    })
    .await;
    let store = lock(&counted).clone().expect("the store is wrapped");
    let handle = world.handle.clone();
    for _ in 0..3 {
        world.ran("say say").await;
    }
    let (a, mut held) = positioned_window(&world.directory, &handle.id, 1, "a").await;
    let log = at_fence(&handle, &a, &mut held, "attached").await;

    // A demand whose read fails.
    let (version, ranges) = (held.version, held.ranges.len());
    store.fail("unit_page");
    let want = json!({ "ranges": [{ "at": "retain", "id": "tail" }, { "at": "around", "position": log[1]["position"], "before": 1, "after": 1 }], "followTail": true, "pinned": [] });
    let params = json!({ "threadId": handle.id, "subscriptionId": "a", "baseWindowVersion": version, "requestId": "broken", "want": want });
    let ctx = CallContext::connection(mixdog_core_api::sink::ConnectionSink::id(&a), mixdog_protocol::Origin::Local, CancellationToken::new());
    let refused = handle.request(CoreRequest { ctx, ..request("thread/window/set", params, "broken") }).await;
    assert!(refused.is_err(), "{refused:?}");
    world.ran("say").await;
    at_fence(&handle, &a, &mut held, "a turn after the refused demand").await;
    assert_eq!((held.version, held.ranges.len()), (version, ranges), "the refused demand changed nothing");

    // A read of what the windows hold fails: the compaction's rows are not read again.
    store.fail("unit_page");
    world.compact_between_turns(9_000).await;
    let emptied = |frames: &[String]| {
        lane_frames(frames)
            .iter()
            .any(|frame| frame["method"] == "thread/window/changed" && frame["params"]["ranges"] == json!([]) && frame["params"]["followTail"] == false)
    };
    for frame in lane_frames(&a.drain_text_until(emptied).await) {
        held.apply(&frame);
    }
    assert!(held.units().is_empty() && !held.follows, "the window holds nothing from the failed read on");
    world.ran("say").await;
    let after: Vec<Value> = lane_frames(&a.drain_text());
    assert!(!after.iter().any(|frame| frame["params"].get("change").is_some()), "no change is sent across the hole: {after:?}");
    for frame in &after {
        held.apply(frame);
    }
    // It asks again, and holds the log; a window attached now is served too.
    demand(&handle, &a, "a", &mut held, "again", json!({ "ranges": [], "followTail": true, "pinned": [] })).await;
    at_fence(&handle, &a, &mut held, "asked again").await;
    let (b, mut fresh) = positioned_window(&world.directory, &handle.id, 2, "b").await;
    at_fence(&handle, &b, &mut fresh, "attached after the failed read").await;
    world.ran("say").await;
    at_fence(&handle, &a, &mut held, "a turn after asking again").await;
    at_fence(&handle, &b, &mut fresh, "a turn after attaching").await;
}

/// A reply streamed in part before its turn failed is a row of the transcript: the window that saw it stream holds
/// it at the turn's completion, and a second window, the whole-transcript view and a reload read it the same, before
/// the turn's failed end; the model's context holds none of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_text_a_failed_turn_streamed_reads_the_same_in_every_window_and_after_a_reload() {
    let mut world = Fenced::new().await;
    let handle = world.handle.clone();
    let (a, mut held) = positioned_window(&world.directory, &handle.id, 1, "a").await;
    let turn = world.ran("stream fail").await;
    let context = world.directory.model_context(&handle.id).read().await.expect("context");
    assert_eq!(context.len(), 1, "the prompt alone: {context:?}");
    reads_the_same_everywhere(&world, &a, &mut held, &["userMessage", "agentMessage", "turnEnd"], "a turn that failed with text streamed").await;
    let texts = held.rows_of("agentMessage", &turn);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(texts[0]["text"].as_str().is_some_and(|text| text.starts_with("streamed")), "{texts:?}");
    assert_eq!(held.rows_of("turnEnd", &turn)[0]["status"], "failed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_part_of_a_two_part_response_reads_once_in_a_completed_turn() {
    each_part_of_a_response_reads_once(2, "").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_part_of_a_two_part_response_reads_once_in_a_stopped_turn() {
    each_part_of_a_response_reads_once(2, "pause").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_part_of_a_two_part_response_reads_once_in_a_failed_turn() {
    each_part_of_a_response_reads_once(2, "fail").await;
}

/// A response of two parts, the second holding a value marked sensitive, is stored redacted and reads as the parts it streamed:
/// each a row under its own id where it stood among the calls, to the window that saw them stream, to one attached later and
/// after a reload.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redacted_message_keeps_the_parts_it_streamed() {
    let mut world = Fenced::recorded().await;
    let (handle, id) = (world.handle.clone(), world.handle.id.clone());
    let fill = json!({ "name": "browser", "arguments": { "action": "fill", "input": { "sensitive": true, "text": MARKED_CODE } } });
    assert!(world.rig.sensitive.remember(id.as_str(), &[fill]));
    let (a, mut held) = positioned_window(&world.directory, &id, 1, "a").await;
    world.ran("seg coded reply").await;
    let log = at_fence(&handle, &a, &mut held, "a redacted message").await;
    let message = log.iter().find(|unit| unit_kinds(unit).contains(&"agentMessage".to_owned())).expect("the message's unit");
    assert_eq!(unit_kinds(message), ["agentMessage", "toolCall", "agentMessage", "toolCall"], "{message}");
    let row = &message["items"][2];
    assert!(row["text"].as_str().is_some_and(|text| text.contains("[redacted]")), "{row}");
    assert_eq!((&row["id"], &message["texts"]), (&json!("seg1"), &Value::Null), "{message}");
    let (b, mut later) = positioned_window(&world.directory, &id, 2, "b").await;
    assert_eq!(at_fence(&handle, &b, &mut later, "attached later").await, log);
    world.directory.release(&id).await;
    let (c, mut again) = positioned_window(&world.directory, &id, 3, "c").await;
    let reloaded = world.directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    assert_eq!(at_fence(&reloaded, &c, &mut again, "after a reload").await, log);
}

/// An old log keeps the rule it was written under: the end of its turn is the one its reply restores, in the reply's
/// unit. A turn added to it now stores its end as a record: its reply shows none, and its end is a unit of its own.
/// The mixed log reads so live, in a window attached later, in the ordered view, and after a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_log_keeps_its_restored_ends_and_gains_turns_that_store_theirs() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let id = old_thread(&store, "sess_old_log").await;
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let done = json!({ "status": "done", "verb": "Completed", "elapsedMs": 1000, "checkpointId": "newcp" });
            let body = json!({ "role": "assistant", "content": "a new answer", "meta": { "transcript": { "messageId": "nm2", "at": 5000, "attemptId": "newatt", "completion": done } } });
            run.port.commit_item(said("newa".to_owned(), "assistant", body)).await.expect("reply");
            let mut result = mixdog_agent::agent_tool::flow::seams::TurnResult::default();
            result.content = "a new answer".into();
            RunOutcome::Completed(Box::new(result))
        })
    }));
    let make = |store: Arc<dyn super::super::ThreadStore>| {
        let mut deps = rig.deps_parts(store);
        deps.transcript = Arc::new(super::super::testing::RecordTranscript::new());
        deps.feeds =
            Arc::new(super::super::store::CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
        SessionDirectory::new(Arc::new(deps))
    };
    let directory = make(store.clone());
    let ends_shown =
        |handle: &SessionHandle| handle.cell.view.load_full().items.iter().filter(|item| matches!(item.as_ref(), ThreadItem::TurnEnd { .. })).count();

    // The old log alone.
    let (a, mut held) = positioned_window(&directory, &id, 1, "a").await;
    let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    let log = at_fence(&handle, &a, &mut held, "the old log").await;
    assert_eq!(log.iter().map(unit_kinds).collect::<Vec<_>>(), [vec!["userMessage"], vec!["agentMessage", "turnEnd"]], "{log:?}");
    assert_eq!(ends_shown(&handle), 1);

    // A turn of today on it.
    turn(&handle, "a new question", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    let log = at_fence(&handle, &a, &mut held, "the mixed log").await;
    let kinds: Vec<Vec<String>> = log.iter().map(unit_kinds).collect();
    assert_eq!(kinds, [vec!["userMessage"], vec!["agentMessage", "turnEnd"], vec!["userMessage"], vec!["agentMessage"], vec!["turnEnd"]], "{log:?}");
    assert_eq!(ends_shown(&handle), 2, "one end a turn in the ordered view");

    // Attached later, and after a restart.
    let (b, mut later) = positioned_window(&directory, &id, 2, "b").await;
    assert_eq!(at_fence(&handle, &b, &mut later, "attached to the mixed log").await, log);
    let restarted = make(store.clone());
    let (c, mut fresh) = positioned_window(&restarted, &id, 3, "c").await;
    let reopened = restarted.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    assert_eq!(at_fence(&reopened, &c, &mut fresh, "the mixed log after a restart").await, log);
    assert_eq!(ends_shown(&reopened), 2, "one end a turn after a restart");
}

/// An oversized newest stored unit whose encoded snapshot would exceed `max_snapshot_bytes` is omitted from the
/// positioned snapshot rather than overflowing the transport reservation and wedging the lane in a lag loop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_newest_unit_delivers_positioned_snapshot_without_lagging() {
    use mixdog_core_api::mock::{MockConnection, MockLimits};
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let big = "z".repeat(12 << 10);
    let big_for_script = big.clone();
    rig.set_script(Arc::new(move |run| {
        let big = big_for_script.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let text = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(t) if t == "huge" => big,
                _ => "small follow-up".to_owned(),
            };
            let item = ItemCommit {
                iid: ItemId::from(format!("a-{}", run.turn)),
                role: Some("assistant".into()),
                model: true,
                visible: true,
                body: json!({ "role": "assistant", "content": text }),
                prompt: None,
            };
            run.port.commit_item(item).await.expect("commit");
            RunOutcome::Completed(Default::default())
        })
    }));
    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(PositionedText);
    let max_snapshot = 8 << 10;
    let feed_limits = mixdog_core_base::feed::FeedLimits { ring_bytes: 1 << 20, max_snapshot_bytes: max_snapshot };
    deps.feeds = Arc::new(super::super::store::CoreThreadFeeds { limits: feed_limits, cpu: mixdog_rt::testing::tokens().cpu_interactive });
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "huge", "op-huge").await;
    stored_rows(&handle, 1).await;

    let limits = MockLimits { queue_bytes: 64 << 10, control_reserve_bytes: 32 << 10, max_snapshot_bytes: max_snapshot, ring_bytes: 1 << 20 };
    let conn = MockConnection::new(mixdog_core_api::ids::ConnectionId(92), limits);
    let (conn, _feed, _sub, snapshot, _) = positioned_subscriber_on(&directory, &handle.id, conn, "sub-big").await;
    assert_eq!(snapshot["method"], "thread/snapshot");
    let raw = serde_json::to_vec(&snapshot).expect("json");
    assert!(raw.len() <= max_snapshot, "delivered snapshot ({}) must fit reservation ({max_snapshot})", raw.len());
    assert_eq!(snapshot["params"]["hasOlder"], json!(true));
    assert_eq!(snapshot["params"]["window"]["followTail"], json!(true));
    assert_eq!(snapshot["params"]["window"]["ranges"], json!([]));
    assert_eq!(snapshot["params"]["window"]["added"], json!([]));

    // A subsequent normal turn still flows over the live `followTail` subscription without lagging.
    turn(&handle, "small", "op-small").await;
    let frames = lane_frames(&conn.drain_text_until(|frames| frames.iter().any(|frame| frame.contains("small follow-up"))).await);
    assert!(frames.iter().any(|frame| frame["method"] == "thread/transcript/changed"), "followTail delivered subsequent unit: {frames:?}");
    directory.shutdown().await;
}
