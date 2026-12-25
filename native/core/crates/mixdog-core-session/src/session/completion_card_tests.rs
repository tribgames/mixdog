//! A completion's card as the owner's log stores it: each completion's text once, a later completion of a burst adding a
//! record of its own size, logs of an earlier build read as they were, and the queue's delivery whole across a restart.

use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;

use mixdog_core_api::call::CallContext;
use mixdog_core_api::ids::ThreadId;
use mixdog_protocol::MaybeBlob;
use mixdog_protocol::ThreadItem;
use mixdog_protocol::message_class::user_text::Blobs;
use mixdog_protocol::message_class::user_text::ReadError;
use mixdog_protocol::message_class::user_text::UserText;
use mixdog_rt::CancellationToken;
use mixdog_store::schema::record::Form;
use mixdog_store::schema::record::QueueAction;
use mixdog_store::schema::record::Record;
use mixdog_tools::exec::TaskNotifier;
use serde_json::Value;
use serde_json::json;

use super::SessionDirectory;
use super::SessionHandle;
use super::testing::Rig;
use super::testing::lock;
use super::tests::echo;
use super::tests::idle;
use super::tests::real_store;
use super::tests::start_thread;
use super::tests::start_with_session;
use crate::eventually_on;

/// An agent's completion as its producer sends it: a task notification whose result is `result`.
fn envelope(task: &str, result: &str) -> String {
    format!(
        "<task-notification>\n<task-id>{task}</task-id>\n<status>completed</status>\n<summary>Agent \"rev\" completed</summary>\n<result>\n{result}\n</result>\n</task-notification>"
    )
}

fn task(k: usize) -> String {
    format!("task-{k:02}")
}

/// The result of completion `k`: a text no other completion holds.
fn payload(k: usize, bytes: usize) -> String {
    let mark = format!("payload-{k:02}-");
    format!("{mark}{}", "x".repeat(bytes - mark.len()))
}

/// The cards in view: `(result, rawResult, count)` of each.
fn cards(handle: &SessionHandle) -> Vec<(String, String, Option<u32>)> {
    let text = |text: &Option<MaybeBlob<mixdog_protocol::SharedText>>| match text {
        Some(MaybeBlob::Inline(text)) => text.as_str().to_owned(),
        _ => String::new(),
    };
    handle
        .cell
        .view
        .load_full()
        .items
        .iter()
        .filter_map(|item| match item.as_ref() {
            ThreadItem::ToolCall { run, .. } => Some((text(&run.result), text(&run.raw_result), run.count)),
            _ => None,
        })
        .collect()
}

/// The text a grouped agent card shows for its responses (`appendAgentResponseTail`): each one numbered, blank-line apart.
fn grouped(raws: &[&str]) -> String {
    raws.iter().enumerate().map(|(at, raw)| format!("{}. agent\n{raw}", at + 1)).collect::<Vec<_>>().join("\n\n")
}

fn encoded(record: &Record) -> String {
    serde_json::to_string(record).expect("a record encodes")
}

/// Ten completions with no turn between them: one card, each completion's text in exactly one card record and in its queue
/// entry (the durable payload its delivery reads) and nowhere else, every later completion adding a record of the same size,
/// and the burst's bytes a constant factor of its texts, not their square.
#[tokio::test(start_paused = true)]
async fn a_burst_stores_each_completion_once_and_grows_by_each_ones_size() {
    const K: usize = 10;
    const BYTES: usize = 4096;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps());
    let owner = start_with_session(&directory, json!({ "autoWakeCompletions": false })).await;
    let id = owner.id.clone();
    let first = rig.store.records(&id).len();
    for k in 0..K {
        directory.finished(&id, "agent", &task(k), "completed", envelope(&task(k), &payload(k, BYTES))).await;
    }
    let enqueued = |rig: &Rig| rig.store.records(&id).iter().filter(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Enqueue)).count();
    eventually_on!(&[&owner.cell.stepped, &rig.store.committed], || (enqueued(&rig) == K && owner.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    let burst: Vec<Record> = rig.store.records(&id).into_iter().skip(first).map(|(_, record)| record).collect();
    fn card(record: &Record) -> bool {
        matches!(record, Record::Item(item) if item.form == Form::Display) || matches!(record, Record::Amend(_))
    }
    for k in 0..K {
        let body = payload(k, BYTES);
        let holders: Vec<&Record> = burst.iter().filter(|record| encoded(record).contains(&body)).collect();
        assert_eq!(holders.iter().filter(|record| card(record)).count(), 1, "completion {k} in one card record");
        assert_eq!(holders.iter().filter(|record| matches!(record, Record::Queue(_))).count(), 1, "completion {k} in its queue entry");
        assert_eq!(holders.len(), 2, "completion {k} stored nowhere else");
        assert_eq!(holders.iter().map(|record| encoded(record).matches(&body).count()).sum::<usize>(), 2, "completion {k} once per record");
    }
    let extensions: Vec<usize> = burst.iter().filter(|record| matches!(record, Record::Amend(_))).map(|record| encoded(record).len()).collect();
    assert_eq!(extensions.len(), K - 1, "the later completions extend the first card");
    assert!(extensions.iter().all(|size| *size == extensions[0]), "each extension is its own completion's size: {extensions:?}");
    let total: usize = burst.iter().map(|record| encoded(record).len()).sum();
    assert!(total < 3 * K * BYTES, "{total} bytes for {} bytes of results", K * BYTES);

    // What the person sees: one card of every response, in order, live and reopened.
    let raws: Vec<String> = (0..K).map(|k| envelope(&task(k), &payload(k, BYTES))).collect();
    let shown = vec![(payload(K - 1, BYTES), grouped(&raws.iter().map(String::as_str).collect::<Vec<_>>()), Some(K as u32))];
    assert_eq!(cards(&owner), shown);
    let reopened = SessionDirectory::new(rig.deps());
    let restored = reopened.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    assert_eq!(cards(&restored), shown);
}

/// The records of a log, committed as a writer of an earlier build committed them.
async fn write_log(store: &Arc<dyn super::ThreadStore>, thread: &str, header: Value, rows: Vec<Value>) -> ThreadId {
    let commit = |value: Value| {
        let record: Record = serde_json::from_value(value).expect("a record");
        let encoded = super::seams::EncodedRecord(mixdog_store::encode::encode_record(record.clone()).expect("encodes"));
        super::seams::CommitRecord { record: Arc::new(record), encoded }
    };
    let id = ThreadId::from(thread);
    let session = commit(json!({ "k": "session", "v": 2, "id": thread, "log_id": "4f1c2a9e0b7d3c5a6e8f9012", "header": { "inline": header } }));
    let rows: Vec<super::seams::CommitRecord> = rows.into_iter().map(commit).collect();
    let (store, created) = (store.clone(), id.clone());
    mixdog_rt::LaneToken::submit(mixdog_rt::testing::tokens().durability_io, &CancellationToken::new(), move |lane| {
        let (mut log, _) = store.create_log(lane, &created, &session).expect("created");
        log.commit(lane, &rows).expect("appended");
    })
    .expect("lane")
    .await
    .expect("job ran");
    id
}

struct NoBlobs;

impl Blobs for NoBlobs {
    fn text_within(&self, _hex: &str, _max_bytes: u64) -> Result<Option<String>, ReadError> {
        Err(ReadError::Missing)
    }
}

/// A log of the earlier build (its card stored as the row it shows, amended whole, and a delivered row whose card holds its
/// texts) reads back as it was stored; a completion now joins that card by its own record, which reads the same live and
/// reopened. A delivered row stored now holds its text once, in its content, and shows the card its content gives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_earlier_builds_card_log_reads_back_unchanged_and_takes_a_new_completion() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let (a, b) = ("first response", "second response");
    let args = json!({ "type": "result", "status": "completed", "task_id": "task-b", "surface": "agent" });
    let old_card = json!({
        "kind": "tool", "id": "card-old", "name": "agent", "args": { "type": "result", "status": "completed", "task_id": "task-a", "surface": "agent" },
        "result": "alpha", "rawResult": a, "isError": false, "expanded": false, "count": 1, "completedCount": 1, "startedAt": 1000, "completedAt": 1000,
        "agentDirection": "inbound", "agentResponseKey": "task-a", "agentResponseHasBody": true, "agentResponseAggregate": false,
        "agentResponseEntries": [{ "key": "task-a", "raw": a, "result": "alpha", "hasBody": true, "isError": false }],
    });
    let mut merged = old_card.clone();
    for (key, value) in [
        ("args", args.clone()),
        ("result", json!("beta")),
        ("rawResult", json!(grouped(&[a, b]))),
        ("count", json!(2)),
        ("completedCount", json!(2)),
        ("completedAt", json!(2000)),
        ("agentResponseKeys", json!(["task-a", "task-b"])),
        ("agentResponseAggregate", json!(true)),
        (
            "agentResponseEntries",
            json!([
                { "key": "task-a", "raw": a, "result": "alpha", "hasBody": true, "isError": false },
                { "key": "task-b", "raw": b, "result": "beta", "hasBody": true, "isError": false },
            ]),
        ),
    ] {
        merged[key] = value;
    }
    let delivered = envelope("task-w", "omega");
    let old_task_card = json!({ "name": "agent", "args": { "type": "result", "task_id": "task-w" }, "result": "omega (stored)", "rawResult": "raw (stored)", "isError": false });
    let wake = json!({ "role": "user", "content": delivered, "meta": {
        "transcript": { "messageId": "om1", "at": 500 }, "source": "task-notification",
        "execution": { "surface": "agent", "id": "task-w", "status": "completed" }, "taskCard": old_task_card } });
    let id = write_log(&store, "sess_old_cards", json!({ "title": "old", "cwd": "/ws", "autoWakeCompletions": false }), vec![
        json!({ "k": "item", "iid": "oldwake", "turn": "oldturn", "role": "user", "form": "message", "model": true, "visible": true, "refs": [], "body": { "inline": wake } }),
        json!({ "k": "run", "rid": "oldturn", "phase": "started", "at": 600 }),
        json!({ "k": "run", "rid": "oldturn", "phase": "completed", "at": 700 }),
        json!({ "k": "item", "iid": "card-old", "form": "display", "model": false, "visible": true, "refs": [], "body": { "inline": old_card } }),
        json!({ "k": "amend", "iid": "card-old", "refs": [], "body": { "inline": merged } }),
    ])
    .await;
    let rig = Rig::new();
    let directory = |store: &Arc<dyn super::ThreadStore>| {
        let mut deps = rig.deps_parts(store.clone());
        deps.transcript = Arc::new(super::testing::RecordTranscript::new());
        SessionDirectory::new(Arc::new(deps))
    };
    let first = directory(&store);
    let handle = first.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    assert_eq!(cards(&handle), [("omega (stored)".to_owned(), "raw (stored)".to_owned(), Some(1)), ("beta".to_owned(), grouped(&[a, b]), Some(2))]);

    let c = envelope("task-c", "gamma");
    first.finished(&id, "agent", "task-c", "completed", c.clone()).await;
    let three = ("gamma".to_owned(), grouped(&[a, b, c.as_str()]), Some(3));
    eventually_on!(&[&handle.cell.stepped], || (cards(&handle).last() == Some(&three) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    let again = directory(&store);
    let reopened = again.open_handle(&id, &CallContext::internal("test")).await.expect("reopen");
    assert_eq!(cards(&reopened).last(), Some(&three));

    // A delivered row as it is stored now: its card holds no copy of the text, and reads the card the text gives.
    let mut row = json!({ "role": "user", "content": delivered, "meta": { "source": "task-notification", "execution": { "surface": "agent", "id": "task-w", "status": "completed" } } });
    mixdog_protocol::message_class::row_facts(&mut row, &mut UserText::new(&NoBlobs));
    let stored = &row["meta"]["taskCard"];
    assert!(stored.is_object() && stored.get("result").is_none() && stored.get("rawResult").is_none(), "{stored}");
    let card = mixdog_protocol::message_class::task_card(&row).expect("a card");
    assert_eq!((card["result"].clone(), card["rawResult"].clone()), (json!("omega"), json!(delivered)));
}

/// What the model was given of completion `k`: the user rows of the model context that hold its text.
fn deliveries(rig: &Rig, id: &ThreadId, k: usize, bytes: usize) -> usize {
    let body = payload(k, bytes);
    rig.store
        .model_context(id)
        .iter()
        .filter(|(_, message)| message["role"] == "user" && message["content"].as_str().is_some_and(|content| content.contains(&body)))
        .count()
}

/// The producer sends every completion of the burst, as it sends again any it holds no answer for after a restart.
async fn send_burst(directory: &SessionDirectory, id: &ThreadId, burst: usize, bytes: usize) {
    for k in 0..burst {
        directory.finished(id, "agent", &task(k), "completed", envelope(&task(k), &payload(k, bytes))).await;
    }
}

/// A restart after any write of a burst and of its delivery: the reopened owner, once a client resumes it, delivers every
/// completion to the model exactly once, whatever its producer sends again.
#[tokio::test(start_paused = true)]
async fn a_restart_between_any_two_writes_neither_loses_nor_repeats_a_completion() {
    const K: usize = 3;
    const BYTES: usize = 64;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps());
    let owner = start_thread(&directory).await;
    let id = owner.id.clone();
    let first = rig.store.records(&id).len();
    let delivered_once = |rig: &Rig, handle: &SessionHandle| {
        (0..K).all(|k| deliveries(rig, &id, k, BYTES) >= 1) && idle(handle) && handle.cell.queue.load().is_empty() && handle.cell.unacked.load(SeqCst) == 0
    };
    send_burst(&directory, &id, K, BYTES).await;
    eventually_on!(&[&owner.cell.stepped, &rig.store.committed], || delivered_once(&rig, owner.as_ref()).then_some(())).await;
    for k in 0..K {
        assert_eq!(deliveries(&rig, &id, k, BYTES), 1, "completion {k} without a restart");
    }

    // Every point a write ends at (a batch is durable whole or not at all), from the burst's first write on.
    let records: Vec<Record> = rig.store.records(&id).into_iter().map(|(_, record)| record).collect();
    let ends: Vec<usize> = lock(&rig.store.batches)
        .iter()
        .scan(0, |end, len| {
            *end += len;
            Some(*end)
        })
        .filter(|end| (first..=records.len()).contains(end))
        .collect();
    for end in ends {
        let after = Rig::new();
        after.set_script(echo());
        after.store.seed(&id, records[..end].to_vec());
        let directory = SessionDirectory::new(after.deps());
        let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");
        eventually_on!(&[&handle.cell.stepped], || handle.recovered().then_some(())).await;
        handle.cell.deliver(super::control::Ctl::Resumed);
        send_burst(&directory, &id, K, BYTES).await;
        eventually_on!(&[&handle.cell.stepped, &after.store.committed], || delivered_once(&after, handle.as_ref()).then_some(())).await;
        for k in 0..K {
            assert_eq!(deliveries(&after, &id, k, BYTES), 1, "completion {k} after a restart at record {end}");
        }
    }
}

async fn listened(handle: &SessionHandle) -> Vec<(String, Option<String>)> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    handle.inbox.send(super::actor::Inbox::Listened(tx)).await.expect("actor takes inbox");
    rx.await.expect("actor answers listened")
}

async fn idle_owner(directory: &SessionDirectory, name: &str) -> Arc<SessionHandle> {
    let id = ThreadId::from(name);
    let header = json!({ "autoWakeCompletions": false }).as_object().cloned().unwrap();
    directory.create_with_id(id.clone(), header, json!({})).await.expect("owner");
    directory.handle(&id).expect("loaded")
}

fn failed_preview(task_id: &str, error: &str) -> (String, Value) {
    let text = format!(
        "background task\ntask_id: {task_id}\nsurface: agent\noperation: spawn\nlabel: worker\nstatus: failed\nstarted: 2026-01-01T00:00:00.000Z\nfinished: 2026-01-01T00:00:01.000Z\nerror: {error}\ntag: worker\nagent: worker"
    );
    let meta = json!({
        "type": "agent_task_result",
        "model_visible": false,
        "execution_surface": "agent",
        "execution_id": task_id,
        "status": "failed",
        "instruction": format!("Agent \"{task_id}\" failed"),
    });
    (text, meta)
}

fn failed_envelope(task_id: &str, error: &str) -> String {
    format!(
        "<task-notification>\n<task-id>{task_id}</task-id>\n<tag>worker</tag>\n<status>failed</status>\n<summary>Agent \"worker\" failed</summary>\n<error>{error}</error>\n</task-notification>"
    )
}

fn tool_cards(handle: &SessionHandle) -> Vec<(String, bool, Option<u32>)> {
    handle
        .cell
        .view
        .load_full()
        .items
        .iter()
        .filter_map(|item| match item.as_ref() {
            ThreadItem::ToolCall { id, run, meta, .. } => {
                let has_body = meta.ext.get("agentResponseHasBody") == Some(&Value::Bool(true));
                Some((id.as_str().to_owned(), has_body, run.count))
            }
            _ => None,
        })
        .collect()
}

fn queued_entry(rig: &Rig, id: &ThreadId, task_id: &str) -> Option<Value> {
    rig.store.records(id).into_iter().find_map(|(_, record)| match record {
        Record::Queue(q) if q.action == QueueAction::Enqueue => match q.entry {
            Some(mixdog_store::schema::blob::Slot::Inline(entry)) if entry.get("executionId").and_then(Value::as_str) == Some(task_id) => Some(entry),
            _ => None,
        },
        _ => None,
    })
}

fn assert_linked(rig: &Rig, id: &ThreadId, task_id: &str, card_id: &str) {
    let entry = queued_entry(rig, id, task_id).expect("queued entry");
    assert_eq!(entry.get("suppressDisplay"), Some(&Value::Bool(true)));
    assert_eq!(entry.get("cardId").and_then(Value::as_str), Some(card_id));
}

/// Non-queued agent completion previews and post-queue restart cards never retain stale `listened`
/// execution/card IDs, while preserving single-card display and queued `cardId` linking in both
/// event orders and when interleaved between a body card and its notification.
#[tokio::test(start_paused = true)]
async fn late_agent_completion_preview_retains_no_listened_ids_and_preserves_delivery_in_both_orders() {
    use std::time::Duration;

    use mixdog_agent::agent_tool::flow::seams::OwnerNotify as _;

    use super::agent_registry::flow::SessionCompletions;
    use super::agent_registry::restart::RestartNotices;

    let error = "agent 'worker' finished without a final answer (stopReason=none, 1 iterations, 0 tool calls)";
    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let completions = SessionCompletions::new(directory.clone());

    // 1. Body delivery before a late failed preview.
    let late = idle_owner(&directory, "sess-late").await;
    assert!(directory.finished(&late.id, "agent", "task-late", "failed", failed_envelope("task-late", error)).await);
    eventually_on!(&[&late.cell.stepped, &rig.store.committed], || {
        (queued_entry(&rig, &late.id, "task-late").is_some() && tool_cards(&late).len() == 1 && late.cell.unacked.load(SeqCst) == 0).then_some(())
    })
    .await;
    let late_card = tool_cards(&late)[0].0.clone();
    let (preview, meta) = failed_preview("task-late", error);
    assert!(completions.notify(late.id.as_str(), &preview, &meta));
    mixdog_rt::time::sleep(Duration::from_millis(50)).await;
    assert!(listened(&late).await.is_empty(), "late preview must not retain listened ids");
    assert_eq!(tool_cards(&late), vec![(late_card.clone(), true, Some(1))]);
    assert_linked(&rig, &late.id, "task-late", &late_card);

    // 2. Preview-only delivery without a matching notification.
    let only = idle_owner(&directory, "sess-only").await;
    let (preview, meta) = failed_preview("task-preview-only", error);
    assert!(completions.notify(only.id.as_str(), &preview, &meta));
    eventually_on!(&[&only.cell.stepped, &rig.store.committed], || { (tool_cards(&only).len() == 1 && only.cell.unacked.load(SeqCst) == 0).then_some(()) })
        .await;
    assert!(listened(&only).await.is_empty(), "preview-only delivery must not retain listened ids");
    assert!(only.cell.queue.load().is_empty());

    // 3. Interleaved late preview between a body card and its matching notification.
    let mid = idle_owner(&directory, "sess-mid").await;
    let mid_body = failed_envelope("task-mid", error);
    assert!(
        directory.show_completion(&mid.id, mid_body.clone(), json!({ "execution_surface": "agent", "execution_id": "task-mid", "status": "failed" })).await
    );
    eventually_on!(&[&mid.cell.stepped, &rig.store.committed], || { (tool_cards(&mid).len() == 1 && mid.cell.unacked.load(SeqCst) == 0).then_some(()) }).await;
    let mid_card = tool_cards(&mid)[0].0.clone();
    let (preview, meta) = failed_preview("task-mid", error);
    assert!(completions.notify(mid.id.as_str(), &preview, &meta));
    mixdog_rt::time::sleep(Duration::from_millis(50)).await;
    directory.queue_completion(&mid.id, "agent", "task-mid", "failed", mid_body, None).await;
    eventually_on!(&[&mid.cell.stepped, &rig.store.committed], || {
        (queued_entry(&rig, &mid.id, "task-mid").is_some() && mid.cell.unacked.load(SeqCst) == 0).then_some(())
    })
    .await;
    assert!(listened(&mid).await.is_empty());
    assert_eq!(tool_cards(&mid), vec![(mid_card.clone(), true, Some(1))]);
    assert_linked(&rig, &mid.id, "task-mid", &mid_card);

    // 4. Normal order: failed preview before body delivery.
    let first = idle_owner(&directory, "sess-first").await;
    let (preview, meta) = failed_preview("task-first", error);
    assert!(completions.notify(first.id.as_str(), &preview, &meta));
    eventually_on!(&[&first.cell.stepped, &rig.store.committed], || { (tool_cards(&first).len() == 1 && first.cell.unacked.load(SeqCst) == 0).then_some(()) })
        .await;
    let first_card = tool_cards(&first)[0].0.clone();
    assert!(listened(&first).await.is_empty());
    assert!(directory.finished(&first.id, "agent", "task-first", "failed", failed_envelope("task-first", error)).await);
    eventually_on!(&[&first.cell.stepped, &rig.store.committed], || {
        (queued_entry(&rig, &first.id, "task-first").is_some() && tool_cards(&first).first().is_some_and(|card| card.1) && first.cell.unacked.load(SeqCst) == 0)
            .then_some(())
    })
    .await;
    assert!(listened(&first).await.is_empty());
    assert_eq!(tool_cards(&first), vec![(first_card.clone(), true, Some(1))]);
    assert_linked(&rig, &first.id, "task-first", &first_card);

    // 5. Queue-less restart display (`queue_durably` before `show`).
    let restart = idle_owner(&directory, "sess-restart").await;
    let restart_body = failed_envelope("restart:task-r1", error);
    RestartNotices::queue_durably(directory.as_ref(), &restart.id, "restart:task-r1", restart_body.clone()).await.expect("queued");
    RestartNotices::show(directory.as_ref(), &restart.id, "restart:task-r1", restart_body).await;
    eventually_on!(&[&restart.cell.stepped, &rig.store.committed], || {
        (tool_cards(&restart).len() == 1 && restart.cell.unacked.load(SeqCst) == 0).then_some(())
    })
    .await;
    assert!(listened(&restart).await.is_empty(), "post-queue restart card must not retain listened ids");
    assert_eq!(tool_cards(&restart).len(), 1);
}

/// A shell's completion: the card shows the facts beside its text, live and reopened, and the queue holds for the model the text
/// alone, with those facts in a field of its own.
#[tokio::test(start_paused = true)]
async fn a_shells_card_shows_more_than_the_text_the_model_reads() {
    let note = "<task-notification>\n<task-id>task-s</task-id>\n<status>completed</status>\n<summary>Shell task \"npm…\"</summary>\n<result>\nok\n</result>\n</task-notification>";
    let whole = "<task-notification>\n<task-id>task-s</task-id>\n<status>completed</status>\n<exit-code>0</exit-code>\n<summary>Shell task completed (exit 0): npm test</summary>\n<result>\nexit code: 0, duration: 3s\nok\n</result>\n</task-notification>";
    let card = json!({ "summary": "Shell task completed (exit 0): npm test", "exitCode": "0", "lead": "exit code: 0, duration: 3s" });
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let owner = idle_owner(&directory, "sess-shell").await;
    assert!(directory.finished_held(&owner.id, "shell", "task-s", None, "completed", note.to_owned(), Some(card.clone()), None).await);
    eventually_on!(&[&owner.cell.stepped, &rig.store.committed], || {
        (queued_entry(&rig, &owner.id, "task-s").is_some() && cards(&owner).len() == 1 && owner.cell.unacked.load(SeqCst) == 0).then_some(())
    })
    .await;
    assert_eq!(cards(&owner)[0].1, whole);
    let entry = queued_entry(&rig, &owner.id, "task-s").expect("queued");
    assert_eq!((&entry["message"], &entry["execution"]["card"]), (&json!(note), &card));
    let reopened = SessionDirectory::new(rig.deps());
    let restored = reopened.open_handle(&owner.id, &CallContext::internal("test")).await.expect("open");
    assert_eq!(cards(&restored)[0].1, whole);
}
