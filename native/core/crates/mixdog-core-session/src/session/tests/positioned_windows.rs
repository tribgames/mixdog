//! Positioned subscriptions: reactions, rebases, fences and recovered windows.

use super::*;

/// `thread/reactions/set`: the reaction is stored on the user's message (an amend of its row), a
/// repeat changes nothing, and the refusals carry Node's text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reaction_is_stored_on_the_users_message_and_refused_as_node_does() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("u1".to_owned()),
                    role: Some("user".into()),
                    model: true,
                    visible: true,
                    body: json!({ "role": "user", "content": "hello", "meta": { "transcript": { "at": 1, "messageId": "m1" } } }),
                    prompt: None,
                })
                .await
                .expect("commit");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps_on(store.clone()));
    let handle = start_thread(&directory).await;
    turn(&handle, "go", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let id = handle.id.clone();
    let react = |params: Value| handle.request(CoreRequest { method: Method("thread/reactions/set"), params, op: None, ctx: CallContext::internal("test") });
    let value = |reply: Result<Reply, CoreError>| match reply.expect("reply") {
        Reply::Value(value) => value,
        Reply::Subscribe(_) => panic!("a value"),
    };

    let set = value(react(json!({ "agentId": "rev", "emoji": "👍", "messagesBack": 0 })).await);
    assert_eq!((set["changed"].clone(), set["messageId"].clone()), (json!(true), json!("m1")));
    assert_eq!(set["reactions"][0]["emoji"], "👍");
    let again = value(react(json!({ "agentId": "rev", "emoji": "👍" })).await);
    assert_eq!(again["changed"], false, "the same emoji again changes nothing");

    let stored = |directory: SessionDirectory| {
        let id = id.clone();
        async move {
            let (_, row) = directory.history_row(&id, "u1").await.expect("read").expect("row");
            let mixdog_store::schema::blob::Slot::Inline(body) = row.body else { panic!("inline") };
            body["meta"]["transcript"].clone()
        }
    };
    let reopened = SessionDirectory::new(rig.deps_on(store.clone()));
    let transcript = stored(reopened).await;
    assert_eq!(transcript["reactions"][0]["agentId"], "rev");
    assert_eq!(transcript["reactions"][0]["emoji"], "👍");

    let domain = |reply: Result<Reply, CoreError>| match reply {
        Err(CoreError::DomainError { message: Some(message), .. }) => message.to_string(),
        other => panic!("a domain error, got {other:?}"),
    };
    let taken = domain(react(json!({ "agentId": "bob", "emoji": "👍", "othersKeep": true })).await);
    assert_eq!(taken, "react: rev already left 👍 on that message");
    let far = domain(react(json!({ "agentId": "rev", "emoji": "🙏", "messagesBack": 3 })).await);
    assert_eq!(far, "react: there are only 1 user messages to react to");

    let removed = value(react(json!({ "agentId": "rev", "emoji": null })).await);
    assert_eq!((removed["changed"].clone(), removed["reactions"].clone()), (json!(true), json!([])));
    let reopened = SessionDirectory::new(rig.deps_on(store));
    assert!(stored(reopened).await.get("reactions").is_none(), "the last removal drops the key");
    let refused = handle.request(request("thread/reactions/set", json!({ "agentId": "rev", "emoji": "👍" }), "op-x")).await;
    assert!(matches!(refused, Err(CoreError::InvalidParams { .. }) | Err(CoreError::PermissionDenied { .. })), "{refused:?}");
}

/// Two subscriptions hold prompt P; A lets it go and B keeps it. A bot's reaction on P (`amend_shown`) is then, on the
/// wire: no row and no gap for A, one replacement of P where it stands for B. A pages P back and is sent it once,
/// amended, at its position; an edit after that fence is A's replacement too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reaction_on_a_prompt_one_subscription_released_is_a_replacement_only_where_it_is_held() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("u1".to_owned()),
                    role: Some("user".into()),
                    model: true,
                    visible: true,
                    body: json!({ "role": "user", "content": "hello", "meta": { "transcript": { "at": 1, "messageId": "m1" } } }),
                    prompt: None,
                })
                .await
                .expect("commit");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = positioned_directory(&rig, store.clone());
    let handle = start_thread(&directory).await;
    turn(&handle, "go", "op-1").await;
    stored_rows(&handle, 1).await;
    let id = handle.id.clone();
    const P: &str = "h1:0:u1";

    let conn = mixdog_core_api::mock::MockConnection::new(mixdog_core_api::ids::ConnectionId(1), mixdog_core_api::mock::MockLimits::default());
    let (a, _feed_a, _sub_a, snapshot_a, after_snapshot) = positioned_subscriber_on(&directory, &id, conn, "a").await;
    let (b, _feed_b, _sub_b, snapshot_b) = positioned_subscriber(&directory, &id, 2, "b").await;
    let holds =
        |snapshot: &Value| snapshot["params"]["window"]["added"][0]["units"].as_array().is_some_and(|units| units.iter().any(|unit| unit["position"] == P));
    assert!(holds(&snapshot_a), "A's snapshot holds the prompt: {snapshot_a}");
    assert!(holds(&snapshot_b), "B's snapshot holds the prompt: {snapshot_b}");
    let seq = |frame: &Value| frame["feed"]["seq"].as_u64();
    let first = snapshot_a["params"]["window"]["windowVersion"].as_u64().expect("the snapshot's window version");
    let snapshot_seq = seq(&snapshot_a).expect("the snapshot's seq");

    // A lets go of everything it holds and stops following the tail: a shrink, with no row bodies.
    let nothing = json!({ "ranges": [], "followTail": false, "pinned": [] });
    let (mut to_a, released) = window_set(&handle, &a, "a", first, "release", nothing.clone()).await;
    assert_eq!(released["params"]["removed"], json!(["tail"]));
    assert_eq!((released["params"]["added"].clone(), released["params"]["ranges"].clone()), (json!([]), json!([])));
    assert_eq!(released["params"]["followTail"], false);
    let released_at = released["params"]["windowVersion"].as_u64().expect("a window version");
    // A demand made of the ranges it no longer holds is refused.
    let stale = json!({ "threadId": id, "subscriptionId": "a", "baseWindowVersion": first, "requestId": "stale", "want": nothing });
    assert!(matches!(handle.request(request("thread/window/set", stale, "stale")).await, Err(CoreError::PreconditionFailed { .. })));

    let react = |emoji: Value| {
        let params = json!({ "agentId": "rev", "emoji": emoji, "messagesBack": 0 });
        handle.request(CoreRequest { method: Method("thread/reactions/set"), params, op: None, ctx: CallContext::internal("test") })
    };
    react(json!("👍")).await.expect("the reaction is stored");

    let changed = |frames: &[String]| frames.iter().any(|frame| frame.contains("thread/transcript/changed"));
    // The record's unit is sent to the subscription that holds it once the amend is stored and read.
    let replaced_in = |frames: &[String]| lane_frames(frames).iter().any(|frame| frame["params"]["change"]["op"] == "replace");
    to_a.extend(lane_frames(&a.drain_text_until(changed).await));
    let to_b = lane_frames(&b.drain_text_until(replaced_in).await);
    let replaced: Vec<&Value> = to_b.iter().filter(|frame| frame["params"]["change"]["op"] == "replace").collect();
    assert_eq!(replaced.len(), 1, "B is sent one replacement: {to_b:?}");
    assert_eq!(replaced[0]["params"]["change"]["unit"]["position"], P);
    assert!(replaced[0]["params"]["change"]["unit"].to_string().contains("👍"));
    // The unit stands at a feed position and takes no seq of its own.
    assert_eq!(replaced[0]["params"]["atFeedPosition"]["seq"], replaced[0]["feed"]["seq"]);

    // A is told the feed moved, with no row, and nothing that grows what it holds.
    let same = to_a.iter().find(|frame| frame["method"] == "thread/transcript/changed").expect("A is told the transcript changed");
    assert!(same["params"].get("change").is_none(), "no row body: {same}");
    assert!(!to_a.iter().any(|frame| frame["method"] == "item/completed" || frame["params"].get("change").is_some()), "{to_a:?}");
    // A window change carries the position it stands at and takes no seq of its own.
    let numbered: Vec<u64> = after_snapshot.iter().chain(&to_a).filter(|frame| frame["method"] != "thread/window/changed").filter_map(seq).collect();
    assert_eq!(numbered.first().copied(), Some(snapshot_seq + 1), "nothing is skipped behind the snapshot");
    assert!(numbered.windows(2).all(|pair| pair[1] == pair[0] + 1), "no gap: {numbered:?}");

    // A pages the prompt back: once, amended, at its position.
    let around = json!({ "ranges": [{ "at": "around", "position": P, "before": 0, "after": 0 }], "followTail": false, "pinned": [] });
    let (_, paged) = window_set(&handle, &a, "a", released_at, "page", around).await;
    let units = paged["params"]["added"][0]["units"].as_array().expect("the range's units");
    assert_eq!(units.len(), 1, "{paged}");
    assert_eq!(units[0]["position"], P);
    assert!(units[0].to_string().contains("👍"));
    assert_eq!(paged["params"]["ranges"].as_array().map(Vec::len), Some(1));
    assert_eq!(paged["params"]["added"][0]["range"], paged["params"]["ranges"][0]["id"]);

    // An edit behind that fence is A's replacement, as it is B's.
    react(Value::Null).await.expect("the reaction is removed");
    for (name, conn) in [("A", &a), ("B", &b)] {
        let frames = lane_frames(&conn.drain_text_until(replaced_in).await);
        let replaced: Vec<&Value> = frames.iter().filter(|frame| frame["params"]["change"]["op"] == "replace").collect();
        assert_eq!(replaced.len(), 1, "{name} is sent one replacement: {frames:?}");
        assert_eq!(replaced[0]["params"]["change"]["unit"]["position"], P);
        assert!(!replaced[0].to_string().contains("👍"), "{name}: the reaction is gone");
    }

    // A stored page reads the prompt once.
    let Reply::Value(page) = directory.request(request("thread/items/list", json!({ "threadId": id, "limit": 50 }), "page")).await.expect("a page") else {
        panic!("a value");
    };
    assert_eq!(page["data"].as_array().expect("rows").iter().filter(|row| row.to_string().contains(P)).count(), 1, "{page}");
}

/// A positioned window is asked for with a `lastItems` window only: with another it is refused, never served as the
/// feed it did not ask for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_positioned_window_over_a_window_of_no_rows_is_refused() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let directory = positioned_directory(&rig, store);
    let handle = start_thread(&directory).await;
    for window in [json!({ "lastTurns": 2 }), json!({ "none": true })] {
        let params = json!({ "threadId": handle.id, "window": window, "positionedWindow": true });
        let refused = handle.request(request("thread/resume", params, "resume")).await;
        assert!(matches!(refused, Err(CoreError::InvalidParams { ref path, .. }) if &**path == "positionedWindow"), "{window}");
    }
    let plain = json!({ "threadId": handle.id, "window": { "lastTurns": 2 } });
    assert!(matches!(handle.request(request("thread/resume", plain, "resume")).await, Ok(Reply::Subscribe(_))));
}

/// A rewind under two positioned subscriptions: each is sent the history reset, then its window in the new lineage (a
/// followed tail cut through ends where the transcript now ends; a subscription that held nothing holds nothing), and
/// the next turn's rows reach the one that follows the tail and are progress for the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rewind_rebases_what_each_positioned_subscription_holds() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let directory = positioned_directory(&rig, store);
    let handle = start_thread(&directory).await;
    turn(&handle, "one", "op-1").await;
    let first_turn = stored_rows(&handle, 0).await;
    turn(&handle, "two", "op-2").await;
    stored_rows(&handle, first_turn).await;
    let id = handle.id.clone();

    let (a, _feed_a, _sub_a, snapshot_a) = positioned_subscriber(&directory, &id, 1, "a").await;
    let (b, _feed_b, _sub_b, snapshot_b) = positioned_subscriber(&directory, &id, 2, "b").await;
    let lineage = snapshot_a["params"]["window"]["lineage"].as_u64().expect("the snapshot's lineage");
    let version_b = snapshot_b["params"]["window"]["windowVersion"].as_u64().expect("a window version");
    window_set(&handle, &b, "b", version_b, "release", json!({ "ranges": [], "followTail": false, "pinned": [] })).await;

    let second = handle
        .cell
        .view
        .load_full()
        .items
        .iter()
        .rev()
        .find(|item| matches!(***item, mixdog_protocol::ThreadItem::UserMessage { .. }))
        .map(|item| item.id().clone())
        .expect("the second prompt's row");
    handle.request(request("thread/rewind", json!({ "threadId": id, "opId": "op-3", "itemId": second }), "op-3")).await.expect("rewind");

    let rebased = |frame: &Value| frame["method"] == "thread/window/changed" && frame["params"].get("requestId").is_none();
    let mut windows = Vec::new();
    for conn in [&a, &b] {
        let frames = lane_frames(&conn.drain_text_until(|frames| lane_frames(frames).iter().any(rebased)).await);
        let reset = frames.iter().position(|frame| frame["method"] == "thread/historyReset").expect("the history reset");
        let changed = frames.iter().position(rebased).expect("the rebased window");
        assert!(reset < changed, "the lineage change is told before the window in it: {frames:?}");
        assert_eq!(frames[changed]["params"]["lineage"], json!(lineage + 1));
        assert_eq!(frames[changed]["params"]["added"], json!([]), "a rebase carries no row bodies");
        windows.push(frames[changed]["params"].clone());
    }
    assert_eq!(windows[0]["ranges"].as_array().map(Vec::len), Some(1), "{}", windows[0]);
    assert_eq!((windows[0]["ranges"][0]["id"].clone(), windows[0]["ranges"][0]["newer"]["kind"].clone()), (json!("tail"), json!("end")));
    assert_eq!((windows[0]["followTail"].clone(), windows[0]["removed"].clone()), (json!(true), json!([])));
    assert_eq!((windows[1]["ranges"].clone(), windows[1]["followTail"].clone()), (json!([]), json!(false)));

    // The next turn is of the new lineage: rows for the subscription that follows the tail, progress for the other.
    turn(&handle, "three", "op-4").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let changed = |frames: &[String]| frames.iter().any(|frame| frame.contains("thread/transcript/changed"));
    // A stored record reaches the follower of the tail as its unit, once it is read.
    let inserted = |frames: &[String]| lane_frames(frames).iter().any(|frame| frame["params"]["change"]["op"] == "insert");
    let to_a = lane_frames(&a.drain_text_until(inserted).await);
    let to_b = lane_frames(&b.drain_text_until(changed).await);
    let transcript = |frames: &[Value]| frames.iter().filter(|frame| frame["method"] == "thread/transcript/changed").cloned().collect::<Vec<_>>();
    assert!(transcript(&to_a).iter().any(|frame| frame["params"]["change"]["op"] == "insert" && frame["params"]["lineage"] == json!(lineage + 1)), "{to_a:?}");
    assert!(transcript(&to_b).iter().all(|frame| frame["params"].get("change").is_none()), "{to_b:?}");
}

/// A queued message that takes over the running turn (`turn/takeover`, the composer's send-now) while a read holds the
/// line: the frame that takes it off the queue waits for the line, so the unit of its row follows that frame before any
/// other and no publication a positioned subscription is sent holds the message in neither the queue nor the rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_taking_over_the_turn_leaves_the_queue_with_its_row_while_a_read_holds_the_line() {
    let data = tempfile::tempdir().expect("data dir");
    let store = super::super::testing::CallCounted::paging(real_store(data.path()).await);
    let rig = Rig::new();
    first_runs_until_cancelled(&rig);
    // The message starts once the turn it takes over is settled: that settle waits until B's demand holds the line. The
    // turn before it settles at once.
    let settle: Arc<tokio::sync::Notify> = Arc::default();
    settle.notify_one();
    let mut deps = rig.deps_parts(store.clone());
    deps.goals = Arc::new(HeldSettle { goals: rig.goals.clone(), release: settle.clone(), settled: Arc::default() });
    let directory = positioned_over(deps);
    let handle = start_thread(&directory).await;
    turn(&handle, "zero", "op-0").await;
    stored_rows(&handle, 0).await;
    let id = handle.id.clone();
    let (a, _feed_a, _sub_a, _snapshot_a) = positioned_subscriber(&directory, &id, 1, "a").await;
    let (b, _feed_b, _sub_b, snapshot_b) = positioned_subscriber(&directory, &id, 2, "b").await;
    let version_b = snapshot_b["params"]["window"]["windowVersion"].as_u64().expect("a window version");
    let (_, released) = window_set(&handle, &b, "b", version_b, "release", json!({ "ranges": [], "followTail": false, "pinned": [] })).await;
    let version_b = released["params"]["windowVersion"].as_u64().expect("a window version");

    turn(&handle, "first", "op-1").await;
    let running = eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load_full()).await.turn.clone();
    let queued = turn(&handle, "next", "op-2").await;
    let params = json!({ "threadId": id, "opId": "op-3", "turnId": running, "queuedId": queued["queuedId"] });
    let Reply::Value(receipt) = handle.request(request("turn/takeover", params, "op-3")).await.expect("the takeover") else {
        panic!("a takeover answers its receipt");
    };
    assert_eq!(receipt["kind"], "accepted", "{receipt}");
    let ended = |frames: &[String]| lane_frames(frames).iter().any(|frame| frame["method"] == "turn/completed");
    let mut to_a = lane_frames(&a.drain_text_until(ended).await);

    // B's demand is read in the line, held at its read, when the start lands: the message stays queued until the read is done.
    let mut read = store.hold("unit_page");
    let asked = window_set(&handle, &b, "b", version_b, "tail", json!({ "ranges": [], "followTail": true, "pinned": [] }));
    tokio::pin!(asked);
    tokio::select! {
        biased;
        _ = &mut asked => panic!("the demand was answered while its read was held"),
        () = async {
            caught_up(&handle).await;
            read.entered("unit_page").await;
            settle.notify_one();
            let landed = || handle.cell.run.load_full().is_some_and(|run| run.turn != running) && handle.cell.unacked.load(std::sync::atomic::Ordering::SeqCst) == 0;
            eventually_on!(&[&handle.cell.stepped], || landed().then_some(())).await;
            caught_up(&handle).await;
        } => {}
    }
    to_a.extend(lane_frames(&a.drain_text()));
    assert_next_still_queued(&to_a);
    read.release();
    asked.await;
    let shown =
        |frames: &[String]| lane_frames(frames).iter().skip_while(|frame| frame["method"] != "turn/started").any(|frame| frame["method"] == "thread/frame");
    to_a.extend(lane_frames(&a.drain_text_until(shown).await));
    assert_next_left_the_queue_with_its_row(&to_a);
}

/// A queued message drained as the turn before it ends while a read holds the line: the end, the dequeue and the message's
/// start are released together once the line is free. The frame the end publishes at once goes out right behind the end, not
/// behind the start, whose row reaches a positioned subscription as its unit after the release.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_drained_as_its_turn_ends_behind_a_read_leaves_the_queue_with_its_row() {
    use super::super::testing::awaiting;

    let data = tempfile::tempdir().expect("data dir");
    let store = super::super::testing::CallCounted::paging(awaiting(|| "the store to open".to_owned(), real_store(data.path())).await);
    let rig = Rig::new();
    let ends = Arc::new(tokio::sync::Notify::new());
    let next_ends = Arc::new(tokio::sync::Notify::new());
    let (script_ends, script_next_ends) = (ends.clone(), next_ends.clone());
    rig.set_script(Arc::new(move |run| {
        let (ends, next_ends) = (script_ends.clone(), script_next_ends.clone());
        Box::pin(async move {
            if run.port.input_durable().await.is_err() {
                return RunOutcome::Interrupted;
            }
            if matches!(&run.input.prompt, mixdog_protocol::PromptContent::Text(text) if text == "first") {
                ends.notified().await;
            } else if matches!(&run.input.prompt, mixdog_protocol::PromptContent::Text(text) if text == "next") {
                next_ends.notified().await;
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = positioned_directory(&rig, store.clone());
    let handle = awaiting(|| "the reply to thread/start".to_owned(), start_thread(&directory)).await;
    awaiting(|| "the reply to turn/start zero".to_owned(), turn(&handle, "zero", "op-0")).await;
    stored_rows(&handle, 0).await;
    let id = handle.id.clone();
    let (a, _feed_a, _sub_a, _snapshot_a) = positioned_subscriber(&directory, &id, 1, "a").await;
    let (b, _feed_b, _sub_b, snapshot_b) = positioned_subscriber(&directory, &id, 2, "b").await;
    let version_b = snapshot_b["params"]["window"]["windowVersion"].as_u64().expect("a window version");
    let (_, released) = window_set(&handle, &b, "b", version_b, "release", json!({ "ranges": [], "followTail": false, "pinned": [] })).await;
    let version_b = released["params"]["windowVersion"].as_u64().expect("a window version");

    awaiting(|| "the reply to turn/start first".to_owned(), turn(&handle, "first", "op-1")).await;
    let first = eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load_full()).await.turn.clone();
    awaiting(|| "the reply to turn/start next".to_owned(), turn(&handle, "next", "op-2")).await;
    // B's demand is read in the line, held at its read, when the turn ends: the end, and the start stored after it, wait for it.
    let mut read = store.hold("unit_page");
    let asked = window_set(&handle, &b, "b", version_b, "tail", json!({ "ranges": [], "followTail": true, "pinned": [] }));
    tokio::pin!(asked);
    tokio::select! {
        biased;
        _ = &mut asked => panic!("the demand was answered while its read was held"),
        () = async {
            read.entered("unit_page").await;
            ends.notify_one();
            let started = || {
                handle.cell.run.load_full().is_some_and(|run| run.turn != first) && handle.cell.unacked.load(std::sync::atomic::Ordering::SeqCst) == 0
            };
            eventually_on!(&[&handle.cell.stepped], || started().then_some(())).await;
            caught_up(&handle).await;
        } => {}
    }
    let mut to_a = lane_frames(&a.drain_text());
    assert_next_still_queued(&to_a);
    read.release();
    next_ends.notify_one();
    asked.await;
    let shown =
        |frames: &[String]| lane_frames(frames).iter().skip_while(|frame| frame["method"] != "turn/started").any(|frame| frame["method"] == "thread/frame");
    let waiting_for = format!("a thread/frame behind a turn/started on A's connection, after the frames drained before the release: {to_a:?}");
    to_a.extend(lane_frames(&drained_until(&a, &waiting_for, shown).await));
    assert_next_left_the_queue_with_its_row(&to_a);
}

/// A frame queued in a lane before the fence is the old ranges': it keeps its row and is written before the window
/// change. A subscription detached before its change is installed is refused and changes nothing for the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frame_queued_before_the_fence_keeps_its_row_and_a_detached_subscription_is_refused() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("u1".to_owned()),
                    role: Some("user".into()),
                    model: true,
                    visible: true,
                    body: json!({ "role": "user", "content": "hello", "meta": { "transcript": { "at": 1, "messageId": "m1" } } }),
                    prompt: None,
                })
                .await
                .expect("commit");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = positioned_directory(&rig, store);
    let handle = start_thread(&directory).await;
    turn(&handle, "go", "op-1").await;
    stored_rows(&handle, 1).await;
    let id = handle.id.clone();
    let (a, feed_a, sub_a, snapshot_a) = positioned_subscriber(&directory, &id, 1, "a").await;
    let (b, _feed_b, _sub_b, _snapshot_b) = positioned_subscriber(&directory, &id, 2, "b").await;
    let first = snapshot_a["params"]["window"]["windowVersion"].as_u64().expect("a window version");
    let react = |emoji: Value| {
        let params = json!({ "agentId": "rev", "emoji": emoji, "messagesBack": 0 });
        handle.request(CoreRequest { method: Method("thread/reactions/set"), params, op: None, ctx: CallContext::internal("test") })
    };
    let nothing = json!({ "ranges": [], "followTail": false, "pinned": [] });

    // The reaction is published while A reads nothing; then A lets go of everything.
    react(json!("👍")).await.expect("the reaction is stored");
    let (to_a, _) = window_set(&handle, &a, "a", first, "release", nothing.clone()).await;
    let replaced = to_a.iter().position(|frame| frame["params"]["change"]["op"] == "replace").expect("the frame queued before the fence keeps its row");
    let changed = to_a.iter().position(|frame| frame["method"] == "thread/window/changed").expect("the window change");
    assert!(replaced < changed, "{to_a:?}");
    assert!(to_a[changed]["params"]["atFeedPosition"]["seq"].as_u64() >= to_a[replaced]["feed"]["seq"].as_u64());

    // A is gone before its next change is installed.
    feed_a.detach(sub_a);
    let late =
        json!({ "threadId": id, "subscriptionId": "a", "baseWindowVersion": to_a[changed]["params"]["windowVersion"], "requestId": "late", "want": nothing });
    assert!(matches!(handle.request(request("thread/window/set", late, "late")).await, Err(CoreError::InvalidParams { .. })));
    react(Value::Null).await.expect("the reaction is removed");
    let seen = |frames: &[String]| lane_frames(frames).iter().filter(|frame| frame["params"]["change"]["op"] == "replace").count() == 2;
    let to_b = lane_frames(&b.drain_text_until(seen).await);
    assert_eq!(to_b.iter().filter(|frame| frame["params"]["change"]["op"] == "replace").count(), 2, "B is sent both edits: {to_b:?}");
}

/// A clear under two positioned subscriptions: every range is retired with no row body, and a subscription that
/// followed the tail follows on in the new lineage.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clear_retires_every_range_a_positioned_subscription_holds() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let directory = positioned_directory(&rig, store);
    let handle = start_thread(&directory).await;
    turn(&handle, "one", "op-1").await;
    stored_rows(&handle, 0).await;
    let id = handle.id.clone();
    let (a, _feed_a, _sub_a, snapshot_a) = positioned_subscriber(&directory, &id, 1, "a").await;
    let (b, _feed_b, _sub_b, snapshot_b) = positioned_subscriber(&directory, &id, 2, "b").await;
    let lineage = snapshot_a["params"]["window"]["lineage"].as_u64().expect("the snapshot's lineage");
    let version_b = snapshot_b["params"]["window"]["windowVersion"].as_u64().expect("a window version");
    window_set(&handle, &b, "b", version_b, "release", json!({ "ranges": [], "followTail": false, "pinned": [] })).await;

    handle.request(request("thread/clear", json!({ "threadId": id, "opId": "op-2" }), "op-2")).await.expect("clear");
    let rebased = |frame: &Value| frame["method"] == "thread/window/changed" && frame["params"].get("requestId").is_none();
    let mut windows = Vec::new();
    for conn in [&a, &b] {
        let frames = lane_frames(&conn.drain_text_until(|frames| lane_frames(frames).iter().any(rebased)).await);
        let changed = frames.iter().find(|frame| rebased(frame)).expect("the rebased window");
        assert_eq!(changed["params"]["lineage"], json!(lineage + 1));
        assert_eq!((changed["params"]["ranges"].clone(), changed["params"]["added"].clone()), (json!([]), json!([])));
        windows.push(changed["params"].clone());
    }
    assert_eq!((windows[0]["removed"].clone(), windows[0]["followTail"].clone()), (json!(["tail"]), json!(true)));
    assert_eq!((windows[1]["removed"].clone(), windows[1]["followTail"].clone()), (json!([]), json!(false)));
}

/// A completion's card is one occurrence from the moment it shows: a positioned subscription is sent it once, as an
/// insertion of its record, and the row the completion's turn then stores shows nothing beside it, live or reopened.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_completions_card_is_one_occurrence_from_its_showing_to_the_row_its_turn_stores() {
    use mixdog_tools::exec::TaskNotifier;
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = positioned_directory(&rig, store.clone());
    let handle = start_thread(&directory).await;
    turn(&handle, "first", "op-1").await;
    stored_rows(&handle, 1).await;
    let id = handle.id.clone();
    let (a, _feed_a, _sub_a, _snapshot) = positioned_subscriber(&directory, &id, 1, "a").await;

    // A completion with a body shows its card, and wakes the turn that takes it in.
    directory.finished(&id, "shell", "job-7", "completed", "job-7 finished.\n\nall green".into()).await;
    let answered = |handle: &SessionHandle| rows(handle).iter().any(|(role, text)| *role == "assistant" && text.starts_with("re: job-7"));
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && answered(&handle)).then_some(())).await;

    let cards = |frame: &Value| -> Vec<Value> {
        let items = frame["params"]["change"]["unit"]["items"].as_array().cloned().unwrap_or_default();
        items.into_iter().filter(|item| item["type"] == "toolCall").collect()
    };
    let frames = lane_frames(&a.drain_text_until(|frames| frames.iter().any(|frame| frame.contains("re: job-7"))).await);
    let shown: Vec<&Value> = frames.iter().filter(|frame| !cards(frame).is_empty()).collect();
    assert_eq!(shown.len(), 1, "the card is sent once: {shown:?}");
    assert_eq!(shown[0]["params"]["change"]["op"], "insert");
    let card = cards(shown[0])[0]["id"].clone();
    assert!(!frames.iter().any(|frame| frame["method"] == "item/completed" && frame["params"]["item"]["type"] == "toolCall"), "{frames:?}");

    // Reopened, the transcript holds that card and no other row for the completion.
    let reopened = SessionDirectory::new(rig.deps_on(store));
    let restored = reopened.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    let stored: Vec<Value> = restored
        .cell
        .view
        .load_full()
        .items
        .iter()
        .filter(|item| matches!(item.as_ref(), ThreadItem::ToolCall { .. }))
        .map(|item| json!(item.id().as_str()))
        .collect();
    assert_eq!(stored, [card]);
}

/// A lane that lagged is recovered by the thread's snapshot, and the snapshot's window is all the subscription holds:
/// the range it had paged in is void, its id and the version it stood at name nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recovered_positioned_subscription_holds_the_snapshots_window_and_nothing_older() {
    use mixdog_core_api::mock::MockConnection;
    use mixdog_core_api::mock::MockLimits;
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let body = json!({ "role": "user", "content": "x".repeat(4096), "meta": { "transcript": { "at": 1, "messageId": "m1" } } });
            let commit = ItemCommit { iid: ItemId::from("u1".to_owned()), role: Some("user".into()), model: true, visible: true, body, prompt: None };
            run.port.commit_item(commit).await.expect("commit");
            RunOutcome::Completed(Default::default())
        })
    }));
    // Snapshots of at most 64 KiB, on a connection whose event budget holds 96 KiB.
    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(PositionedText);
    let feed_limits = mixdog_core_base::feed::FeedLimits { ring_bytes: 1 << 20, max_snapshot_bytes: 64 << 10 };
    deps.feeds = Arc::new(super::super::store::CoreThreadFeeds { limits: feed_limits, cpu: mixdog_rt::testing::tokens().cpu_interactive });
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "go", "op-1").await;
    stored_rows(&handle, 1).await;
    let id = handle.id.clone();
    const P: &str = "h1:0:u1";
    let limits = MockLimits { queue_bytes: 160 << 10, control_reserve_bytes: 64 << 10, max_snapshot_bytes: 64 << 10, ring_bytes: 1 << 20 };
    let conn = MockConnection::new(mixdog_core_api::ids::ConnectionId(1), limits);
    let (a, _feed_a, _sub_a, snapshot, _) = positioned_subscriber_on(&directory, &id, conn, "a").await;
    let first = snapshot["params"]["window"]["windowVersion"].as_u64().expect("a window version");

    // A holds the prompt as a range of its own and lets the tail go.
    let around = json!({ "ranges": [{ "at": "around", "position": P, "before": 0, "after": 0 }], "followTail": false, "pinned": [] });
    let (_, paged) = window_set(&handle, &a, "a", first, "page", around).await;
    let old_range = paged["params"]["ranges"][0]["id"].clone();
    let paged_at = paged["params"]["windowVersion"].as_u64().expect("a window version");

    // Forty edits of that prompt while A reads nothing: more rows than its connection's budget holds.
    for edit in 0..40 {
        let emoji = if edit % 2 == 0 { json!("👍") } else { Value::Null };
        let params = json!({ "agentId": "rev", "emoji": emoji, "messagesBack": 0 });
        handle.request(CoreRequest { method: Method("thread/reactions/set"), params, op: None, ctx: CallContext::internal("test") }).await.expect("an edit");
    }
    let recovered = |frames: &[String]| lane_frames(frames).iter().any(|frame| frame["method"] == "thread/snapshot");
    let frames = lane_frames(&a.drain_text_until(recovered).await);
    let again = frames.iter().find(|frame| frame["method"] == "thread/snapshot").expect("the recovery's snapshot");
    let ids: Vec<&Value> = again["params"]["window"]["ranges"].as_array().expect("ranges").iter().map(|range| &range["id"]).collect();
    assert_eq!(ids, [&json!("tail")], "the snapshot's window is the whole truth: {again}");
    let recovered_at = again["params"]["window"]["windowVersion"].as_u64().expect("a window version");

    // The version it stood at and the range it had are void.
    let set = |base: u64, want: Value, request_id: &'static str| {
        let params = json!({ "threadId": id, "subscriptionId": "a", "baseWindowVersion": base, "requestId": request_id, "want": want });
        handle.request(request("thread/window/set", params, request_id))
    };
    let nothing = json!({ "ranges": [], "followTail": false, "pinned": [] });
    assert!(matches!(set(paged_at, nothing, "stale").await, Err(CoreError::PreconditionFailed { .. })));
    let retain = json!({ "ranges": [{ "at": "retain", "id": old_range }], "followTail": false, "pinned": [] });
    assert!(matches!(set(recovered_at, retain, "void").await, Err(CoreError::InvalidParams { .. })));
}
