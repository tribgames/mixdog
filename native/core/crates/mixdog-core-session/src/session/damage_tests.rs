//! A conversation whose stored log is damaged, over the real store: what a client is told, what a repair keeps, and that
//! it can be deleted.

use std::path::PathBuf;
use std::sync::Arc;

use mixdog_core_api::CoreError;
use mixdog_core_api::Reply;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::domain::mock::MockOwnership;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::thread::ThreadDirectory;
use mixdog_core_api::thread::ThreadHandle;
use mixdog_rt::CancellationToken;
use mixdog_store::log::log_name;
use mixdog_store::sqlite::SqliteStore;
use serde_json::Value;
use serde_json::json;

use super::ItemCommit;
use super::RunOutcome;
use super::SessionDirectory;
use super::SessionHandle;
use super::StoreThreads;
use super::run::Compaction;
use super::seams::ThreadStore;
use super::testing::DataDir;
use super::testing::Rig;
use super::testing::Script;
use super::tests::idle;
use super::tests::left_idle;
use super::tests::request;
use super::tests::settled_idle;
use super::tests::start_thread;
use super::tests::turn;
use crate::eventually_on;

/// Each run reads its context and answers `re: <prompt>`; one whose prompt could not be stored ends without an answer, and
/// `compact` leaves a summary alone in the context once it is let go on.
fn answers(compact: Arc<tokio::sync::Notify>) -> Script {
    Arc::new(move |run| {
        let compact = compact.clone();
        Box::pin(async move {
            if run.port.input_durable().await.is_err() {
                return RunOutcome::Interrupted;
            }
            let mixdog_protocol::PromptContent::Text(text) = &run.input.prompt else { panic!("a text") };
            if text == "compact" {
                compact.notified().await;
                let summary = (ItemId::from("itm_summary"), json!({ "role": "user", "content": "a summary" }));
                run.port.compacted(Compaction { replacement: vec![summary], at: 10_000, dropped_count: 1, dropped: None }).await.expect("compacted");
            } else if let Err(error) = run.context.read().await {
                return RunOutcome::Failed(mixdog_protocol::TurnError { message: error.to_string(), data: json!({}), provider_error: None });
            }
            let body = json!({ "role": "assistant", "content": format!("re: {text}") });
            let iid = ItemId::from(format!("a-{}", run.turn));
            run.port.commit_item(ItemCommit { iid, role: Some("assistant".into()), model: true, visible: true, body, prompt: None }).await.expect("commit");
            RunOutcome::Completed(Default::default())
        })
    })
}

/// Holds the next open once its thread is loaded and before the directory has it, until told.
#[derive(Clone, Default)]
struct HeldOpen(Arc<std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>>);

#[async_trait::async_trait]
impl super::NewThreadRoute for HeldOpen {
    async fn adopt(&self, _: &ThreadId, _: Option<&serde_json::Map<String, Value>>) -> Result<serde_json::Map<String, Value>, String> {
        Ok(Default::default())
    }
    async fn adopt_control(&self, _: &ThreadId) -> Result<serde_json::Map<String, Value>, String> {
        Ok(Default::default())
    }
    async fn seat(&self, _: &ThreadId) -> Result<(), String> {
        Ok(())
    }
    fn boot(&self, _: &ThreadId, _: &mixdog_store::schema::record::Header) {
        let held = self.0.lock().unwrap().take();
        if let Some(held) = held {
            // Hands the worker's other tasks on: the read this waits for may be one of them.
            tokio::task::block_in_place(|| held.recv()).expect("the test lets the open go on");
        }
    }
}

struct World {
    data: DataDir,
    index: SqliteStore,
    threads: Arc<StoreThreads>,
    rig: Rig,
    directory: SessionDirectory,
    compact: Arc<tokio::sync::Notify>,
    held_open: HeldOpen,
}

impl World {
    async fn new() -> Self {
        Self::over(DataDir::default()).await
    }

    /// The next start over the same files.
    async fn restarted(self) -> Self {
        self.data.close_databases();
        Self::over(self.data).await
    }

    /// The next start over the same files, its index made again from the logs.
    async fn restarted_without_index(self) -> Self {
        self.data.close_databases();
        std::fs::remove_dir_all(self.data.path().join("index")).unwrap();
        Self::over(self.data).await
    }

    async fn over(data: DataDir) -> Self {
        let tokens = mixdog_rt::testing::tokens();
        let root = data.path().to_path_buf();
        let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");
        let index = data.index(index);
        let threads =
            Arc::new(StoreThreads::over_data_dir(data.path(), index.clone(), Arc::new(MockOwnership::default()), tokens.maintenance_io).await.expect("store"));
        let rig = Rig::new();
        let compact = Arc::<tokio::sync::Notify>::default();
        rig.set_script(answers(compact.clone()));
        let mut deps = rig.deps_parts(threads.clone());
        deps.transcript = Arc::new(super::testing::RecordTranscript::new());
        let held_open = HeldOpen::default();
        deps.new_route = Arc::new(held_open.clone());
        let directory = SessionDirectory::new(Arc::new(deps));
        Self { data, index, threads, rig, directory, compact, held_open }
    }

    fn dir(&self, id: &ThreadId) -> PathBuf {
        self.data.path().join("sessions").join(id.as_str())
    }

    async fn left(&self, handle: &SessionHandle) {
        handle.cell.subscribed(true);
        left_idle(handle).await;
        eventually_on!(&[&handle.cell.stepped, self.directory.left()], || self.directory.handle(&handle.id).is_none().then_some(())).await;
        self.directory.unload_settled(&handle.id).await;
    }

    /// A conversation of the turns `one`, `two` and `three`, unloaded.
    async fn conversation(&self) -> ThreadId {
        let handle = start_thread(&self.directory).await;
        for (n, prompt) in ["one", "two", "three"].into_iter().enumerate() {
            turn(&handle, prompt, &format!("op-{n}")).await;
            eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
        }
        self.left(&handle).await;
        handle.id.clone()
    }

    /// One byte changed in the first frame of the log that holds `mark`; with `tail`, also in the checkpoint the close wrote,
    /// so the damage lies after the newest anchor.
    fn damage(&self, id: &ThreadId, mark: &str, tail: bool) -> Vec<u8> {
        let path = self.dir(id).join(log_name(0));
        let mut bytes = std::fs::read(&path).unwrap();
        let at = bytes.windows(mark.len()).position(|part| part == mark.as_bytes()).expect("the mark is in the log");
        bytes[at] ^= 0x01;
        if tail {
            let checkpoint = b"{\"k\":\"checkpoint\"";
            let at = bytes.windows(checkpoint.len()).rposition(|part| part == checkpoint).expect("the close wrote a checkpoint");
            bytes[at + 6] ^= 0x01;
        }
        // In place: a loaded conversation may have the log open.
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().write(true).open(&path).unwrap(), &bytes).unwrap();
        bytes
    }

    async fn open(&self, id: &ThreadId) -> Arc<SessionHandle> {
        self.directory.open_handle(id, &CallContext::internal("test")).await.expect("the conversation opens")
    }

    /// `thread/repair` as a client asks it.
    async fn repair(&self, id: &ThreadId) -> Result<Value, CoreError> {
        let mut asked = request("thread/repair", json!({ "threadId": id }), "unused");
        asked.op = None;
        match self.open(id).await.request(asked).await? {
            Reply::Value(value) => Ok(value),
            _ => panic!("a value"),
        }
    }

    async fn fork(&self, id: &ThreadId) -> Arc<SessionHandle> {
        let reply = self.open(id).await.request(request("thread/fork", json!({ "threadId": id, "opId": "op-fork" }), "op-fork")).await;
        let Reply::Value(value) = reply.expect("the fork answers") else { panic!("a value") };
        self.open(&ThreadId::from(value["thread"]["id"].as_str().expect("the fork's id"))).await
    }

    /// The conversation takes a message and its answer, stored.
    async fn says(&self, handle: &SessionHandle, prompt: &str) {
        turn(handle, prompt, &format!("op-{}", &prompt[..prompt.len().min(20)])).await;
        let answered = format!("re: {prompt}");
        eventually_on!(&[&handle.cell.stepped], || (settled_idle(handle) && texts(handle).contains(&answered)).then_some(())).await;
        assert!(handle.cell.recovered.load(std::sync::atomic::Ordering::SeqCst), "nothing is left unwritten");
    }

    /// A message sent to a conversation that takes no write is not taken as sent, and the damage alone is told: no failed save.
    async fn is_not_sent(&self, handle: &SessionHandle) {
        let params = json!({ "threadId": handle.id, "opId": "op-x", "input": { "prompt": "lost" } });
        let refused = handle.request(request("turn/start", params, "op-x")).await;
        eventually_on!(&[&handle.cell.stepped], || (idle(handle) && !texts(handle).iter().any(|text| text == "lost")).then_some(())).await;
        assert!(refused.is_err(), "{:?}", refused.is_ok());
        let told = self.rig.notices.0.lock().unwrap().clone();
        assert!(!told.contains(&"save-failed".to_owned()), "{told:?}");
    }

    /// What the open clients were told of the damage, in order.
    fn damages(&self, id: &ThreadId) -> Vec<Value> {
        let frames = self.rig.feeds.frames(id.as_str()).into_iter();
        frames.filter(|(_, method, _)| method == "thread/damage/updated").map(|(_, _, params)| params["value"].clone()).collect()
    }

    fn log(&self, id: &ThreadId) -> Vec<u8> {
        std::fs::read(self.dir(id).join(log_name(0))).unwrap()
    }

    /// One batch written to the stored log of an unloaded conversation, as a process killed right after it leaves it.
    async fn append(&self, id: &ThreadId, records: Vec<Value>) {
        use mixdog_store::log;
        let encode = |record| mixdog_store::encode::encode_record(serde_json::from_value(record).unwrap()).unwrap();
        let records = records.into_iter().map(encode).collect();
        let (dir, index, blobs) = (self.dir(id), self.index.clone(), mixdog_store::blobs::BlobStore::new(self.data.path()));
        let written = mixdog_rt::LaneToken::submit(mixdog_rt::testing::tokens().durability_io, &CancellationToken::new(), move |lane| {
            let opened = log::open_log(lane, &dir, &blobs, &index).unwrap();
            let deps = log::WriterDeps { io: Arc::new(log::OsIo), blobs, ownership: Arc::new(MockOwnership::default()), index: Arc::new(index) };
            log::LogWriter::open(lane, opened, deps).unwrap().append_barrier(lane, records).unwrap().projection
        });
        self.index.project(written.unwrap().await.unwrap()).await.unwrap();
    }

    /// Every blob file of the store.
    fn blobs(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut dirs = vec![self.data.path().join("blobs")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if entry.path().is_dir() { dirs.push(entry.path()) } else { found.push(entry.path()) }
            }
        }
        found
    }

    async fn header_patch(&self, handle: &SessionHandle, set: Value) {
        let mut asked = request("thread/header/patch", json!({ "threadId": handle.id, "set": set, "unset": [] }), "unused");
        (asked.op, asked.ctx) = (None, CallContext::internal("test"));
        handle.request(asked).await.expect("the header is patched");
    }

    async fn delete(&self, id: &ThreadId) -> Value {
        match self.directory.request(request("thread/delete", json!({ "threadId": id, "opId": "op-delete" }), "op-delete")).await.expect("the delete answers") {
            Reply::Value(value) => value,
            _ => panic!("a value"),
        }
    }
}

/// What the transcript shows, a row each: a message's text, or a row's kind.
fn texts(handle: &SessionHandle) -> Vec<String> {
    let shown = handle.view_items();
    shown
        .iter()
        .filter_map(|item| {
            let item = serde_json::to_value(&**item).unwrap();
            match item["type"].as_str().unwrap() {
                "userMessage" => item.pointer("/content/0/text").and_then(Value::as_str).map(str::to_owned),
                "agentMessage" => item["text"].as_str().map(str::to_owned),
                "statusRow" => item["kind"].as_str().map(str::to_owned),
                _ => None,
            }
        })
        .collect()
}

/// The prompts offered for recall, newest first.
fn prompts(handle: &SessionHandle) -> Vec<String> {
    let held = handle.cell.view.load_full().state.prompt_history_list.clone().unwrap_or_default();
    held.iter().map(|prompt| prompt.to_string()).collect()
}

fn damage_of(handle: &SessionHandle) -> Option<Value> {
    handle.cell.view.load_full().state.damage.map(|damage| serde_json::to_value(damage).unwrap())
}

fn refusal(result: Result<Value, CoreError>) -> String {
    match result {
        Err(CoreError::DomainError { code: Some(code), message: Some(message), .. }) if !message.is_empty() => code.to_string(),
        other => panic!("a refusal with its message: {other:?}"),
    }
}

/// Damage after the newest anchor: the conversation opens with what lies before it and says so; the repair keeps exactly
/// that, puts the rest aside, and the conversation goes on in the same run, on another client and after it is opened again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repaired_conversation_goes_on_from_before_its_damage() {
    let world = World::new().await;
    let id = world.conversation().await;
    let whole = world.open(&id).await;
    let before = texts(&whole);
    world.left(&whole).await;
    let damaged = world.damage(&id, "two", true);

    let handle = world.open(&id).await;
    let kept = texts(&handle);
    assert!(before.starts_with(&kept) && kept.iter().any(|text| text == "one") && !kept.iter().any(|text| text == "two"), "{kept:?} of {before:?}");
    let told = damage_of(&handle).expect("the damage is told");
    assert_eq!(told["repairable"], true);
    let kept_until = told["keptUntil"].as_i64().expect("the time of the last message kept");
    world.is_not_sent(&handle).await;

    assert_eq!(world.repair(&id).await.expect("repaired"), json!({ "repaired": true, "keptUntil": kept_until }));
    assert_eq!(damage_of(&handle), None);
    let mut repaired = kept.clone();
    repaired.push("repaired".into());
    assert_eq!(texts(&handle), repaired);
    assert_eq!(world.damages(&id), [Value::Null], "every open client hears that it is gone");

    world.says(&handle, "four").await;
    let context: Vec<Value> = handle.history_context().read().await.expect("the context").into_iter().map(|(_, body)| body["content"].clone()).collect();
    assert!(context.contains(&json!("one")) && context.contains(&json!("four")) && !context.contains(&json!("two")), "{context:?}");
    assert!(!context.iter().any(|content| content.to_string().contains("repaired")), "the line is no message: {context:?}");
    let header = handle.cell.header.load_full();
    assert!(header.get("repairedAt").is_some_and(Value::is_i64) && header.get("repairCutOrdinal").is_some_and(Value::is_u64), "{header:?}");

    // A second press is harmless, and the line is there after a reload.
    assert_eq!(world.repair(&id).await.expect("again")["keptUntil"], kept_until);
    let shown = texts(&handle);
    world.left(&handle).await;
    let again = world.open(&id).await;
    assert_eq!((texts(&again), damage_of(&again)), (shown, None));

    let kept_aside: Vec<PathBuf> = std::fs::read_dir(world.data.path().join("quarantine/session_damage")).unwrap().map(|entry| entry.unwrap().path()).collect();
    let [aside] = kept_aside.as_slice() else { panic!("one repair: {kept_aside:?}") };
    let cut = std::fs::read(aside.join(log_name(0))).unwrap();
    assert!(damaged.ends_with(&cut) && !cut.is_empty(), "the bytes cut off are kept as they were");
    // As the list does: the row is read once the index has the writes acknowledged before it.
    world.threads.projected().await;
    let summary: Value = serde_json::from_str(&world.index.summary(id.as_str()).await.unwrap().expect("listed")).unwrap();
    let messages = context.len() as u64;
    assert_eq!(summary["messageCount"], messages, "the list counts what is there: {summary}");

    // Damaged again, further back.
    world.left(&again).await;
    world.damage(&id, "one", true);
    assert_eq!(world.repair(&id).await.expect("repaired again")["repaired"], true);
    let handle = world.open(&id).await;
    assert!(!texts(&handle).iter().any(|text| text == "four"));
    world.says(&handle, "five").await;
}

/// Damage in the middle of a turn: the open ends the turn that was cut, which it can store only once the log is repaired.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_the_damage_cut_is_ended_with_the_repair() {
    let world = World::new().await;
    let id = world.conversation().await;
    world.damage(&id, "re: two", true);
    let handle = world.open(&id).await;
    let kept = texts(&handle);
    assert_eq!(kept.last().map(String::as_str), Some("two"), "{kept:?}");
    world.repair(&id).await.expect("repaired");
    world.says(&handle, "four").await;
    let shown = texts(&handle);
    assert_eq!(shown, [&kept[..], &["repaired", "four", "re: four"].map(str::to_owned)].concat());
    world.left(&handle).await;
    let again = world.open(&id).await;
    assert_eq!((texts(&again), damage_of(&again)), (shown, None));
    let log = world.log(&id);
    world.left(&again).await;
    world.open(&id).await;
    assert_eq!(world.log(&id), log, "nothing is left to end");
}

/// Two clients ask at once: one cut, one line, both told it is done.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_repairs_asked_at_once_are_one() {
    let world = World::new().await;
    let id = world.conversation().await;
    world.damage(&id, "two", true);
    let handle = world.open(&id).await;
    let (first, second) = tokio::join!(world.repair(&id), world.repair(&id));
    assert_eq!(first.expect("first"), second.expect("second"));
    assert_eq!(texts(&handle).iter().filter(|text| *text == "repaired").count(), 1);
    assert_eq!(std::fs::read_dir(world.data.path().join("quarantine/session_damage")).unwrap().count(), 1);
}

/// Damage of a row the newest anchor and the model context both lie behind: the conversation opens with what lies after it,
/// goes on, tells no damage, and a repair of it cuts nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversation_with_older_damage_is_never_cut() {
    let world = World::new().await;
    let id = world.conversation().await;
    let handle = world.open(&id).await;
    world.compact.notify_one();
    turn(&handle, "compact", "op-compact").await;
    eventually_on!(&[&handle.cell.stepped], || (settled_idle(&handle) && texts(&handle).iter().any(|text| text == "re: compact")).then_some(())).await;
    world.left(&handle).await;
    let damaged = world.damage(&id, "two", false);
    let handle = world.open(&id).await;
    assert!(texts(&handle).iter().any(|text| text == "three") && !texts(&handle).iter().any(|text| text == "one"), "{:?}", texts(&handle));
    assert!(handle.cell.view.load_full().has_older, "older rows are said to be there");
    assert_eq!(world.repair(&id).await.expect("the same answer")["repaired"], true);
    assert_eq!(world.log(&id), damaged, "nothing is cut");
    assert!(!world.data.path().join("quarantine").exists());
    world.says(&handle, "four").await;
    assert!(world.log(&id).starts_with(&damaged), "it takes messages");
    assert_eq!((damage_of(&handle), world.damages(&id)), (None, Vec::new()));
}

/// Nothing in the core asks for a repair, and what it cannot restore says no: a sub-agent's log, one another conversation
/// continues past the damage.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repair_is_refused_for_what_it_cannot_restore() {
    let world = World::new().await;
    let id = world.conversation().await;
    let handle = world.open(&id).await;
    let last = handle.view_items().iter().rev().find_map(|item| match &**item {
        mixdog_protocol::ThreadItem::AgentMessage { id, .. } => Some(id.clone()),
        _ => None,
    });
    let forked = json!({ "threadId": id, "opId": "op-at", "throughPosition": last.expect("an answer") });
    handle.request(request("thread/fork", forked, "op-at")).await.expect("forked from its last answer");
    world.left(&handle).await;
    let damaged = world.damage(&id, "two", true);
    assert_eq!(refusal(world.repair(&id).await), "REPAIR_CONTINUED");
    assert_eq!(world.log(&id), damaged);
    let handle = world.open(&id).await;
    assert_eq!(damage_of(&handle).expect("still told")["repairable"], true);
    let mut asked = request("thread/repair", json!({ "threadId": id }), "unused");
    (asked.op, asked.ctx) = (None, CallContext::internal("schedule"));
    assert!(handle.request(asked).await.is_err(), "only a person's client repairs");
    assert_eq!(world.log(&id), damaged);

    let id = world.conversation().await;
    let handle = world.open(&id).await;
    world.header_patch(&handle, json!({ "agent": "worker", "owner": "agent", "parentSessionId": "sess_parent", "visibility": "agent-only" })).await;
    world.left(&handle).await;
    let damaged = world.damage(&id, "two", true);
    let handle = world.open(&id).await;
    assert_eq!(damage_of(&handle).expect("told")["repairable"], false);
    assert_eq!(refusal(world.repair(&id).await), "REPAIR_NOT_POSSIBLE");
    assert_eq!(world.log(&id), damaged);
}

/// The conversation is told to be damaged in a way no repair helps.
async fn told_unreadable(handle: &SessionHandle) -> Value {
    let told = eventually_on!(&[&handle.cell.stepped], || damage_of(handle)).await;
    assert!(told["repairable"] == false && told["keptUntil"].is_i64(), "{told}");
    told
}

/// Older damage of a row the model context holds: the log takes writes, but no turn can run on it. That is told with the
/// open's own read of the context, each time it is opened; its fork has a stand-in in the row's place and goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_context_that_cannot_be_read_is_told_and_forked() {
    let world = World::new().await;
    let id = world.conversation().await;
    let damaged = world.damage(&id, "two", false);
    let handle = world.open(&id).await;
    let told = told_unreadable(&handle).await;
    world.is_not_sent(&handle).await;
    assert_eq!(world.damages(&id), [told], "told once, live");
    assert_eq!(refusal(world.repair(&id).await), "REPAIR_NOT_POSSIBLE");
    world.header_patch(&handle, json!({ "title": "still written" })).await;
    assert!(world.log(&id).starts_with(&damaged) && world.log(&id).len() > damaged.len(), "it takes writes, and nothing is cut");

    let fork = world.fork(&id).await;
    let held = texts(&fork);
    let at = |wanted: &str| held.iter().position(|text| text == wanted).unwrap_or_else(|| panic!("{wanted} in {held:?}"));
    let lost = at(mixdog_store::context::LOST_BODY);
    assert!(at("one") < lost && lost < at("re: two") && at("re: two") < at("three"), "{held:?}");
    assert_eq!(held.iter().filter(|text| *text == mixdog_store::context::LOST_BODY).count(), 1);
    world.says(&fork, "on").await;
    assert_eq!(damage_of(&fork), None);

    world.left(&handle).await;
    let handle = world.open(&id).await;
    told_unreadable(&handle).await;
    // A clear leaves nothing of the context.
    handle.request(request("thread/clear", json!({ "threadId": id, "opId": "op-clear" }), "op-clear")).await.expect("cleared");
    eventually_on!(&[&handle.cell.stepped], || (damage_of(&handle).is_none() && settled_idle(&handle)).then_some(())).await;
    world.says(&handle, "after").await;
}

/// The open's own read of the context may meet the damage before the directory has the thread; no read follows it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn damage_met_before_the_open_ends_is_told() {
    let world = World::new().await;
    let id = world.conversation().await;
    world.damage(&id, "two", false);
    let watch = world.threads.context_damage.lock().unwrap().clone().expect("the directory watches");
    let (met, held) = std::sync::mpsc::channel();
    *world.held_open.0.lock().unwrap() = Some(held);
    world.threads.watch_context_damage(Arc::new(move |thread| {
        watch(thread);
        let _ = met.send(());
    }));
    let handle = world.open(&id).await;
    let told = told_unreadable(&handle).await;
    assert_eq!(world.damages(&id), [told], "told once");
}

/// Damage met while the thread's control lane is full is told all the same. The runtime's one worker is held, so the actor
/// takes nothing off the lane while the damage is met.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn damage_met_with_a_full_control_lane_is_told() {
    let world = World::new().await;
    let id = world.conversation().await;
    let handle = world.open(&id).await;
    handle.image_gate.settled().await;
    world.damage(&id, "two", false);
    let watch = world.threads.context_damage.lock().unwrap().clone().expect("the directory watches");
    let (holds, held) = tokio::sync::oneshot::channel();
    let (go, stop) = std::sync::mpsc::channel::<()>();
    let worker = tokio::spawn(async move {
        let _ = holds.send(());
        let _ = stop.recv();
    });
    held.await.expect("the worker is held");
    while handle.cell.ctl_tx.try_send(super::control::Ctl::Unsubscribed).is_ok() {}
    watch(&id);
    watch(&id);
    go.send(()).expect("the worker waits");
    worker.await.expect("the worker is let go");
    let told = told_unreadable(&handle).await;
    assert_eq!(world.damages(&id), [told], "told once");
}

/// A compaction that leaves the damaged row out ends the state, in the same run and for the next open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_past_the_damage_ends_it() {
    let world = World::new().await;
    let id = world.conversation().await;
    let handle = world.open(&id).await;
    world.says(&handle, "four").await;
    turn(&handle, "compact", "op-compact").await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(std::sync::atomic::Ordering::SeqCst) == 0 && !idle(&handle)).then_some(())).await;
    world.damage(&id, "two", false);
    handle.history_context().read().await.expect_err("the damaged row fails it");
    told_unreadable(&handle).await;
    world.compact.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (damage_of(&handle).is_none() && settled_idle(&handle)).then_some(())).await;
    assert_eq!(world.damages(&id).last(), Some(&Value::Null));
    world.says(&handle, "after").await;
    world.left(&handle).await;
    let handle = world.open(&id).await;
    world.says(&handle, "again").await;
    assert_eq!(damage_of(&handle), None);
}

/// The index made again from a log with older damage holds no row past it: the context without them is not taken for a whole
/// one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_context_a_new_index_lacks_rows_of_is_told_too() {
    let world = World::new().await;
    let id = world.conversation().await;
    world.damage(&id, "two", false);
    let world = world.restarted_without_index().await;
    let handle = world.open(&id).await;
    told_unreadable(&handle).await;
    let fork = world.fork(&id).await;
    let held = texts(&fork);
    assert!(held.iter().any(|text| text == "one") && held.iter().any(|text| text == mixdog_store::context::LOST_BODY), "{held:?}");
    world.says(&fork, "on").await;
}

/// What repairs set aside goes with the conversation, and only that; a removal that fails leaves the rest to the next purge.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_repairs_set_aside_is_deleted_with_the_conversation() {
    let world = World::new().await;
    let id = world.conversation().await;
    for mark in ["two", "one"] {
        world.damage(&id, mark, true);
        world.repair(&id).await.expect("repaired");
        world.left(&*world.open(&id).await).await;
    }
    let quarantine = world.data.path().join("quarantine");
    let aside = || {
        let mut names: Vec<String> =
            std::fs::read_dir(quarantine.join("session_damage")).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    };
    assert_eq!(aside().len(), 2);
    let own = aside()[0].clone();
    let others = [format!("damage%2F{id}0%2F0%2F9"), format!("damage%2F0{id}%2F0%2F9")];
    for other in others.iter().map(|name| quarantine.join("session_damage").join(name)).chain([quarantine.join("parse_error").join(&own)]) {
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("kept"), "x").unwrap();
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(quarantine.join("session_damage").join(&own).join("reason.json")).unwrap();
        let _ = world.directory.request(request("thread/delete", json!({ "threadId": id, "opId": "op-delete" }), "op-delete")).await;
        world.directory.unload_settled(&id).await;
        assert!(world.threads.purge_deleted().await.is_err());
        assert!(world.dir(&id).exists(), "the rest waits for the next purge");
        drop(held);
    }
    #[cfg(not(windows))]
    world.delete(&id).await;
    world.directory.unload_settled(&id).await;
    world.threads.purge_deleted().await.expect("purged");
    assert!(!world.dir(&id).exists());
    let mut left = others.to_vec();
    left.sort();
    assert_eq!(aside(), left);
    assert!(quarantine.join("parse_error").join(&own).join("kept").exists());
}

/// Deleted the ordinary way a damaged conversation is gone, wherever its damage lies.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_damaged_conversation_is_deleted() {
    for tail in [true, false] {
        for open in [true, false] {
            let world = World::new().await;
            let id = world.conversation().await;
            world.damage(&id, "two", tail);
            if open {
                world.open(&id).await;
            }
            assert_eq!(world.delete(&id).await, json!(true), "tail {tail}, open {open}");
            world.directory.unload_settled(&id).await;
            world.threads.purge_deleted().await.expect("purged");
            assert!(!world.dir(&id).exists(), "tail {tail}, open {open}: its folder is gone");
            assert_eq!(world.index.summary(id.as_str()).await.unwrap(), None, "tail {tail}, open {open}: listed no more");
            assert!(world.directory.stored_header(&id).await.is_none(), "tail {tail}, open {open}");
        }
    }
}

/// A fork of a conversation that takes no write is a healthy one holding what is still readable, and outlives its source.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_of_a_damaged_conversation_holds_what_is_readable() {
    let world = World::new().await;
    let id = world.conversation().await;
    let damaged = world.damage(&id, "two", true);
    let kept = texts(&*world.open(&id).await);
    let fork = world.fork(&id).await;
    let held = texts(&fork);
    assert!(held.iter().any(|text| text == "one") && !held.iter().any(|text| text == "two"), "{held:?} of {kept:?}");
    assert_eq!(damage_of(&fork), None);
    world.says(&fork, "on").await;
    assert_eq!(world.log(&id), damaged, "its source is as it was");
    assert_eq!(world.delete(&id).await, json!(true));
    world.says(&fork, "further").await;
}

/// A conversation that lost contents its state needs: told apart as one no repair helps, still forked with a stand-in where
/// a message's content is gone, and deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversation_that_lost_contents_is_forked_and_deleted() {
    let world = World::new().await;
    let handle = start_thread(&world.directory).await;
    world.says(&handle, "one").await;
    let long = format!("long {}", "x".repeat(mixdog_protocol::INLINE_MAX));
    let before = world.blobs();
    world.says(&handle, &long).await;
    world.header_patch(&handle, json!({ "note": "y".repeat(mixdog_protocol::INLINE_MAX) })).await;
    world.says(&handle, "three").await;
    let id = handle.id.clone();
    world.left(&handle).await;
    for blob in world.blobs().into_iter().filter(|blob| !before.contains(blob)) {
        std::fs::remove_file(blob).unwrap();
    }
    let log = world.log(&id);

    let handle = world.open(&id).await;
    assert_eq!(damage_of(&handle).expect("told")["repairable"], false);
    world.is_not_sent(&handle).await;
    assert!(texts(&handle).iter().any(|text| text == mixdog_store::context::LOST_BODY), "{:?}", texts(&handle));
    assert_eq!(refusal(world.repair(&id).await), "REPAIR_NOT_POSSIBLE");
    assert_eq!(world.log(&id), log, "nothing is cut");

    let fork = world.fork(&id).await;
    let held = texts(&fork);
    assert!(held.iter().any(|text| text == "one") && held.iter().any(|text| text == "three"), "{held:?}");
    assert!(held.iter().any(|text| text == mixdog_store::context::LOST_BODY), "the missing message is marked: {held:?}");
    assert_eq!(damage_of(&fork), None);
    world.says(&fork, "on").await;

    assert_eq!(world.delete(&id).await, json!(true));
    world.directory.unload_settled(&id).await;
    world.threads.purge_deleted().await.expect("purged");
    assert!(!world.dir(&id).exists(), "its folder is gone");
}

/// The prompts cut off are offered no more: not by the damaged conversation, not after its repair. (The prompts of a folder
/// are kept apart from its conversations; a new rig has none.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cut_prompts_are_not_offered() {
    let world = World::new().await;
    let id = world.conversation().await;
    world.damage(&id, "two", true);
    let world = world.restarted().await;
    let handle = world.open(&id).await;
    assert_eq!(prompts(&handle), ["one"]);
    world.repair(&id).await.expect("repaired");
    assert_eq!(prompts(&handle), ["one"]);
    world.says(&handle, "four").await;
    assert_eq!(prompts(&handle), ["four", "one"]);
}

/// The log was cut and its rows in the index were not made again: the repair is told as failed and the damage stays told.
/// The next repair, open, delete or start makes them, and the conversation is whole up to the cut.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repair_the_index_did_not_follow_is_finished_by_what_comes_next() {
    for next in ["repair", "open", "fork", "delete", "start"] {
        let mut world = World::new().await;
        let id = world.conversation().await;
        world.damage(&id, "two", true);
        let mut handle = world.open(&id).await;
        let kept = texts(&handle);
        world.index.refuse_next_reproject();
        assert_eq!(refusal(world.repair(&id).await), "REPAIR_FAILED", "{next}");
        assert_eq!(damage_of(&handle).expect("still told")["repairable"], true, "{next}");
        match next {
            "repair" => {
                assert_eq!(world.repair(&id).await.expect("repaired")["repaired"], true);
                assert_eq!(texts(&handle), [&kept[..], &["repaired".to_owned()]].concat());
            }
            "fork" => {
                let fork = world.fork(&id).await;
                assert!(texts(&fork).iter().any(|text| text == "one"), "{:?}", texts(&fork));
                continue;
            }
            "delete" => {
                assert_eq!(world.delete(&id).await, json!(true));
                world.directory.unload_settled(&id).await;
                world.threads.purge_deleted().await.expect("purged");
                assert!(!world.dir(&id).exists());
                continue;
            }
            _ => {
                world.left(&handle).await;
                if next == "start" {
                    drop(handle);
                    world = world.restarted().await;
                }
                handle = world.open(&id).await;
                assert_eq!((texts(&handle), damage_of(&handle)), (kept, None), "{next}");
            }
        }
        world.says(&handle, "four").await;
        world.threads.projected().await;
        let summary: Value = serde_json::from_str(&world.index.summary(id.as_str()).await.unwrap().expect("listed")).unwrap();
        assert_eq!(summary["messageCount"], handle.history_context().read().await.expect("the context").len(), "{next}: {summary}");
    }
}

/// A damaged group file is cut from its head on, one ordinal before what the open read to: a repair whose index step failed
/// after that cut is finished by the next one all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_repair_of_a_group_file_is_finished() {
    let world = World::new().await;
    let id = world.conversation().await;
    let row = |n: usize| {
        let body = json!({ "role": "assistant", "content": format!("{n} {}", "x".repeat(200 * 1024)) });
        json!({ "k": "item", "iid": format!("big-{n}"), "role": "assistant", "form": "message", "model": true, "visible": true, "refs": [], "body": { "inline": body } })
    };
    world.append(&id, (0..11).map(row).collect()).await;
    let group = world.dir(&id).join(log_name(2));
    let mut bytes = std::fs::read(&group).expect("a batch this large is a group file");
    let middle = bytes.len() / 2;
    bytes[middle] ^= 0x01;
    std::fs::write(&group, bytes).unwrap();

    let handle = world.open(&id).await;
    let kept = texts(&handle);
    world.index.refuse_next_reproject();
    assert_eq!(refusal(world.repair(&id).await), "REPAIR_FAILED");
    assert!(!group.exists(), "the cut was made");
    assert_eq!(world.repair(&id).await.expect("repaired")["repaired"], true);
    assert_eq!((texts(&handle), damage_of(&handle)), ([&kept[..], &["repaired".to_owned()]].concat(), None));
    world.says(&handle, "four").await;
}

/// An interrupted turn whose rows and draft lost their contents opens, told as one no repair helps, is read, forked and deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupted_turn_that_lost_contents_opens() {
    let world = World::new().await;
    let id = world.conversation().await;
    let before = world.blobs();
    let long = "x".repeat(mixdog_protocol::INLINE_MAX);
    let records = vec![
        json!({ "k": "run", "rid": "cut", "phase": "started", "at": 1 }),
        json!({ "k": "draft", "rid": "cut", "body": { "inline": { "text": long } } }),
        json!({ "k": "item", "iid": "tool", "turn": "cut", "role": "tool", "form": "message", "model": true, "visible": true, "refs": [],
            "body": { "inline": { "role": "tool", "toolCallId": "c1", "content": long } } }),
        json!({ "k": "item", "iid": "note", "turn": "cut", "role": "user", "form": "display", "model": false, "visible": true, "refs": [],
            "body": { "inline": { "kind": "user", "text": long } } }),
    ];
    world.append(&id, records).await;
    let result = json!({ "results": [{ "role": "tool", "toolCallId": "c1", "content": "the result" }] });
    std::fs::write(mixdog_store::draft_file::path(&world.dir(&id), "cut"), format!("{result}\n")).unwrap();
    let lost: Vec<PathBuf> = world.blobs().into_iter().filter(|blob| !before.contains(blob)).collect();
    assert_eq!(lost.len(), 3);
    for blob in lost {
        std::fs::remove_file(blob).unwrap();
    }

    let handle = world.open(&id).await;
    assert!(texts(&handle).iter().any(|text| text == "three"), "{:?}", texts(&handle));
    assert_eq!(damage_of(&handle).expect("told")["repairable"], false);
    let (threads, asked) = (world.threads.clone(), id.clone());
    let read = mixdog_rt::LaneToken::submit(mixdog_rt::testing::tokens().interactive_io, &CancellationToken::new(), move |lane| {
        threads.any_user_message(lane, &asked, &mut |body| body["text"] == "none such")
    });
    assert!(!read.unwrap().await.unwrap().expect("a lost row is passed over"));
    let fork = world.fork(&id).await;
    world.says(&fork, "on").await;
    assert_eq!(world.delete(&id).await, json!(true));
}

/// A bot's log is offered no repair wherever the bot speaks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bots_conversation_is_offered_no_repair() {
    let world = World::new().await;
    let id = world.conversation().await;
    let handle = world.open(&id).await;
    world.header_patch(&handle, json!({ "sessionMode": "agent" })).await;
    world.left(&handle).await;
    world.damage(&id, "two", true);
    assert_eq!(damage_of(&*world.open(&id).await).expect("told")["repairable"], false);
}
