use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;

use mixdog_core_api::CoreError;
use mixdog_core_api::Reply;
use mixdog_core_api::domain::mock::MockOwnership;
use mixdog_core_api::ids::ThreadId;
use mixdog_rt::CancellationToken;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneToken;
use mixdog_rt::LaneTokens;
use mixdog_store::fsio::AppendStep;
use mixdog_store::schema::record::ItemRecord;
use mixdog_store::schema::record::Record;
use mixdog_store::sqlite::SqliteStore;
use serde_json::Value;
use serde_json::json;

use super::SessionLanes;
use super::ThreadStore;
use super::Transcript;
use super::read_trace::ReadCtl;
use super::reads::items_window;
use super::reads::list_from_tail;
use super::reads::page;
use super::seams::AppendPosition;
use super::seams::BarrierError;
use super::seams::CommitRecord;
use super::seams::EncodedRecord;
use super::seams::HeldBy;
use super::seams::PageAsk;
use super::seams::PageAt;
use super::seams::PageRead;
use super::seams::SessionLog;
use super::store::StoreThreads;
use super::transcript::RecordTranscript;
use mixdog_protocol::ThreadItem;

const LOG_ID: &str = "4f1c2a9e0b7d3c5a6e8f9012";

type Log = Arc<Mutex<Box<dyn SessionLog>>>;

fn commit(value: Value) -> CommitRecord {
    let record: Record = serde_json::from_value(value).expect("a record");
    let encoded = EncodedRecord(mixdog_store::encode::encode_record(record.clone()).expect("encodes"));
    CommitRecord { record: Arc::new(record), encoded }
}

/// A row the transcript shows as the stored Node display row `body`.
fn row(iid: &str, turn: &str, visible: bool, body: Value) -> CommitRecord {
    commit(json!({"k":"item","iid":iid,"turn":turn,"form":"display","model":false,"visible":visible,"refs":[],"body":{"inline":body}}))
}

fn assistant(i: usize, turn: &str, visible: bool) -> CommitRecord {
    let id = format!("a{i}");
    row(&id, turn, visible, json!({ "kind": "assistant", "id": id, "text": format!("{i}{}", "x".repeat(i % 9)) }))
}

fn user(iid: &str, submission: &str, turn: &str) -> CommitRecord {
    row(iid, turn, true, json!({ "kind": "user", "id": iid, "text": "hi", "clientSubmissionId": submission }))
}

/// `n` plain rows `a0..`.
fn plain(n: usize) -> Vec<CommitRecord> {
    (0..n).map(|i| assistant(i, "t0", true)).collect()
}

/// A history of 700 stored rows: hidden rows, turns of 50, user rows shown under their submission ids, one of them under an
/// id (`a650`) an assistant row far newer also shows, a user row (`u640`) whose item id the newest rows show and whose
/// submission id is another, one named as an older assistant row (`a30`), and a compaction in the middle.
fn big() -> Vec<CommitRecord> {
    let mut rows = Vec::new();
    for i in 0..700 {
        let turn = format!("t{}", i / 50);
        rows.push(match i {
            100 => user("u100", "a650", &turn),
            640 => user("a30", "s640", &turn),
            _ if i % 40 == 0 => user(&format!("u{i}"), &format!("s{i}"), &turn),
            _ => assistant(i, &turn, i % 17 != 3),
        });
        if i == 350 {
            rows.push(commit(json!({"k":"compacted","cid":"c350","dropped_count":10,
                "replacement":{"inline":[{"iid":"c350-0","body":{"role":"user","content":"summary"}}]}})));
        }
    }
    rows
}

async fn index_over(data: &Path, tokens: LaneTokens) -> SqliteStore {
    let root = data.to_path_buf();
    LaneToken::submit(tokens.maintenance_io, &CancellationToken::new(), move |lane| {
        SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
    })
    .expect("lane")
    .await
    .expect("job ran")
    .expect("index")
}

async fn create(threads: &Arc<StoreThreads>, tokens: LaneTokens, thread: &str, rows: Vec<CommitRecord>) -> Log {
    let (threads, thread) = (threads.clone(), ThreadId::from(thread));
    let session = commit(json!({"k":"session","v":2,"id":thread.as_str(),"log_id":LOG_ID,"header":{"inline":{"title":"t"}}}));
    LaneToken::submit(tokens.durability_io, &CancellationToken::new(), move |lane| {
        let (mut log, _) = threads.create_log(lane, &thread, &session).expect("created");
        log.commit(lane, &rows).expect("appended");
        Arc::new(Mutex::new(log))
    })
    .expect("lane")
    .await
    .expect("job ran")
}

/// The trait's own `history_tail`: every other method is the store's. The whole histories it cuts are read once: no test writes
/// to a thread it reads through one.
struct DefaultTail {
    store: Arc<StoreThreads>,
    read: Mutex<HashMap<ThreadId, (u64, Vec<ItemRecord>, Vec<super::seams::RowDecor>)>>,
}

impl DefaultTail {
    fn over(store: &Arc<StoreThreads>) -> Arc<dyn ThreadStore> {
        Arc::new(Self { store: store.clone(), read: Mutex::default() })
    }
}

impl ThreadStore for DefaultTail {
    fn read_head(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<super::seams::HeadRead, CoreError> {
        self.store.read_head(lane, id)
    }
    fn read_header(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<mixdog_store::schema::record::Header, CoreError> {
        self.store.read_header(lane, id)
    }
    fn queued_ids(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Vec<String>, CoreError> {
        self.store.queued_ids(lane, id)
    }
    fn read_log_id(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<String, CoreError> {
        self.store.read_log_id(lane, id)
    }
    fn read_window(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, head: &super::seams::HeadRead) -> Result<super::seams::WindowRead, CoreError> {
        self.store.read_window(lane, id, head)
    }
    fn decode(
        &self,
        lane: &InLane<mixdog_rt::CpuInteractive>,
        id: &ThreadId,
        head: super::seams::HeadRead,
        window: super::seams::WindowRead,
    ) -> Result<super::seams::OpenedLog, CoreError> {
        self.store.decode(lane, id, head, window)
    }
    fn user_rows(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Vec<ItemRecord>, CoreError> {
        self.store.user_rows(lane, id)
    }
    fn history_rows(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<(u64, Vec<ItemRecord>), CoreError> {
        self.store.history_rows(lane, id)
    }
    fn undo_history(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, shown: &str) -> Result<super::seams::StoredUndoRead, CoreError> {
        self.store.undo_history(lane, id, shown)
    }
    fn own_messages(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        span: mixdog_store::sqlite::rewind::MessageSpan,
    ) -> Result<super::seams::StoredMessages, CoreError> {
        self.store.own_messages(lane, id, span)
    }
    /// The seam's own default with the store's marks: the whole history read, then cut to its newest rows.
    fn history_tail_decor(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        rows: usize,
    ) -> Result<(u64, Vec<ItemRecord>, Vec<super::seams::RowDecor>, bool), CoreError> {
        let held = self.read.lock().unwrap().get(id).cloned();
        let (rev, mut all, mut decor) = match held {
            Some(read) => read,
            None => {
                let (rev, all, decor, _) = self.store.history_tail_decor(lane, id, usize::MAX)?;
                self.read.lock().unwrap().insert(id.clone(), (rev, all.clone(), decor.clone()));
                (rev, all, decor)
            }
        };
        let complete = all.len() <= rows;
        let cut = all.len().saturating_sub(rows);
        all.drain(..cut);
        decor.drain(..cut.min(decor.len()));
        Ok((rev, all, decor, complete))
    }
    fn thread_op(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, op: &str) -> Result<Option<super::seams::StoredOp>, CoreError> {
        self.store.thread_op(lane, id, op)
    }
    fn committed_op(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, op: &str) -> Result<Option<super::seams::StoredOp>, CoreError> {
        self.store.committed_op(lane, id, op)
    }
    fn fenced_ops(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Vec<String>, CoreError> {
        self.store.fenced_ops(lane, id)
    }
    fn history_row(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, iid: &str) -> Result<Option<(u64, ItemRecord)>, CoreError> {
        self.store.history_row(lane, id, iid)
    }
    fn rewind_targets(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        before: Option<u64>,
        limit: usize,
    ) -> Result<(u64, Vec<mixdog_store::sqlite::rewind::RewindTarget>), CoreError> {
        self.store.rewind_targets(lane, id, before, limit)
    }
    fn rewind_target(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, shown: &str) -> Result<Option<crate::session::seams::StoredRewind>, CoreError> {
        self.store.rewind_target(lane, id, shown)
    }
    fn compaction_entry(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, iid: &str) -> Result<Option<mixdog_store::sqlite::CompactionEntry>, CoreError> {
        self.store.compaction_entry(lane, id, iid)
    }
    fn context_io(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, read: Option<super::seams::ContextRead>) -> Result<super::seams::ContextRead, CoreError> {
        self.store.context_io(lane, id, read)
    }
    fn context_len(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<usize, CoreError> {
        self.store.context_len(lane, id)
    }
    fn context_from_io(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, skip: usize) -> Result<super::seams::ContextRead, CoreError> {
        self.store.context_from_io(lane, id, skip)
    }
    fn session_meta(&self, id: &ThreadId) -> futures::future::BoxFuture<'static, Result<Option<super::seams::SessionMeta>, CoreError>> {
        self.store.session_meta(id)
    }
    fn purge_deleted(&self) -> futures::future::BoxFuture<'static, Result<Vec<String>, CoreError>> {
        self.store.purge_deleted()
    }
    fn copies_of(&self, id: &ThreadId) -> futures::future::BoxFuture<'static, Result<super::seams::OffloadCopies, CoreError>> {
        self.store.copies_of(id)
    }
    fn record_offload_scan(&self, session: &str, ordinal: i64, sources: Vec<String>) -> futures::future::BoxFuture<'static, Result<(), CoreError>> {
        self.store.record_offload_scan(session, ordinal, sources)
    }
    fn context_cpu(&self, lane: &InLane<mixdog_rt::CpuInteractive>, read: super::seams::ContextRead) -> Result<super::seams::ContextStep, CoreError> {
        self.store.context_cpu(lane, read)
    }
    fn open_log(&self, lane: &InLane<DurabilityIo>, id: &ThreadId, at: AppendPosition) -> Result<Box<dyn SessionLog>, BarrierError> {
        self.store.open_log(lane, id, at)
    }
    fn create_log(&self, lane: &InLane<DurabilityIo>, id: &ThreadId, session: &CommitRecord) -> Result<(Box<dyn SessionLog>, u64), BarrierError> {
        self.store.create_log(lane, id, session)
    }
    fn archived_agent_parents(&self, child: &ThreadId) -> futures::future::BoxFuture<'static, Result<Vec<ThreadId>, CoreError>> {
        self.store.archived_agent_parents(child)
    }
    fn draft_write(&self, lane: &InLane<DurabilityIo>, id: &ThreadId, write: &super::turn_draft::DraftWrite) -> Result<(), CoreError> {
        self.store.draft_write(lane, id, write)
    }
}

fn lanes(tokens: LaneTokens) -> SessionLanes {
    SessionLanes { cpu: tokens.cpu_interactive, io: tokens.interactive_io, durability: tokens.durability_io }
}

/// The page of the whole history, as the reads built it before they read tails.
async fn whole(store: &Arc<dyn ThreadStore>, tokens: LaneTokens, id: &ThreadId, params: &Value) -> Result<Reply, CoreError> {
    whole_page(id, &whole_rows(store, tokens, id).await?, params)
}

/// A whole history's revision and the rows it shows.
type WholeRows = (u64, Vec<(ThreadItem, usize)>);

fn whole_page(id: &ThreadId, (rev, rows): &WholeRows, params: &Value) -> Result<Reply, CoreError> {
    Ok(items_window(id, *rev, rows, true, &serde_json::from_value(params.clone()).expect("params"))?.expect("the whole history decides every page"))
}

async fn whole_rows(store: &Arc<dyn ThreadStore>, tokens: LaneTokens, id: &ThreadId) -> Result<WholeRows, CoreError> {
    let token = CancellationToken::new();
    let (thread, reading) = (id.clone(), store.clone());
    // The whole history as `reads::history` reads it: every record, marked as a page marks it.
    let (rev, records, decor, _) =
        tokens.interactive_io.submit(&token, move |lane| reading.history_tail_decor(lane, &thread, usize::MAX)).expect("lane").await.expect("job ran")?;
    let transcript = RecordTranscript::new();
    let rows = tokens
        .cpu_interactive
        .submit(&token, move |lane| {
            let mut rows: Vec<(ThreadItem, usize)> = Vec::new();
            for (at, record) in records.iter().enumerate() {
                super::reads::decorate(&mut rows, transcript.rows(lane, record), decor.get(at));
            }
            rows
        })
        .expect("lane")
        .await
        .expect("job ran");
    Ok((rev, rows))
}

/// The page read from the newest rows, and the most rows it read.
async fn tailed(store: &Arc<dyn ThreadStore>, tokens: LaneTokens, id: &ThreadId, params: &Value) -> (Result<Reply, CoreError>, usize) {
    let transcript: Arc<dyn Transcript> = Arc::new(RecordTranscript::new());
    let widest = std::cell::Cell::new(0);
    let ctl = ReadCtl::untraced(CancellationToken::new());
    let got = list_from_tail(id, &serde_json::from_value(params.clone()).expect("params"), |at, n| {
        if at == PageAt::Newest {
            widest.set(widest.get().max(n));
        }
        let (store, transcript, id, ctl) = (store.clone(), transcript.clone(), id.clone(), ctl.clone());
        async move { page(&store, &transcript, lanes(tokens), &id, at, n, &ctl).await }
    })
    .await;
    (got, widest.get())
}

fn shapes_of_big() -> Vec<Value> {
    let mut shapes = Vec::new();
    for limit in [1, 128, 129, 256, 257, 512] {
        shapes.push(json!({ "limit": limit }));
    }
    shapes.push(json!({}));
    shapes.push(json!({ "limit": 50, "byteBudget": 300 }));
    shapes.push(json!({ "limit": 20, "sortDirection": "asc" }));
    // Cursors in the newest rows, outside them, aliases, a hidden row's id, a missing one, the typed form.
    let cursors = [
        json!("a699"),
        json!("a600"),
        json!("a650"),
        json!("a30"),
        json!("u640"),
        json!("s640"),
        json!("a5"),
        json!("a3"),
        json!("c350-0"),
        json!("nope"),
        json!({ "type": "item", "itemId": "a650" }),
    ];
    for cursor in cursors {
        for direction in ["desc", "asc"] {
            shapes.push(json!({ "limit": 3, "cursor": cursor, "sortDirection": direction }));
        }
    }
    // A turn filter: matching in the newest rows, matching only older ones, matching nothing; with and without a cursor.
    for turn in ["t13", "t3", "none"] {
        shapes.push(json!({ "limit": 5, "turnId": turn }));
        shapes.push(json!({ "limit": 5, "turnId": turn, "sortDirection": "asc" }));
        for cursor in ["a650", "a160"] {
            shapes.push(json!({ "limit": 5, "turnId": turn, "cursor": cursor }));
            shapes.push(json!({ "limit": 5, "turnId": turn, "cursor": cursor, "sortDirection": "asc" }));
        }
    }
    shapes
}

fn compare_cases() -> Vec<(ThreadId, Value)> {
    let mut cases: Vec<(ThreadId, Value)> = shapes_of_big().into_iter().map(|shape| (ThreadId::from("big"), shape)).collect();
    for n in [129, 200, 201, 257] {
        for limit in [1, 128, 129, 200, 201, 256, 257] {
            cases.push((ThreadId::from(format!("n{n}").as_str()), json!({ "limit": limit })));
        }
        cases.push((ThreadId::from(format!("n{n}").as_str()), json!({ "limit": 200, "sortDirection": "asc" })));
    }
    cases
}

async fn compare_case(
    label: &str,
    stores: &[(&str, Arc<dyn ThreadStore>)],
    tokens: LaneTokens,
    history: &WholeRows,
    id: ThreadId,
    mut shape: Value,
) -> Result<Option<usize>, String> {
    shape["threadId"] = json!(id);
    let want = whole_page(&id, history, &shape);
    let mut newest = None;
    for (path, store) in stores {
        let (got, widest) = tailed(store, tokens, &id, &shape).await;
        let what = format!("{label}/{path}: {shape}");
        if shape == json!({ "threadId": "big", "limit": 1 }) {
            newest = Some(widest);
        }
        match (&want, got) {
            (Ok(Reply::Value(want)), Ok(Reply::Value(got))) if &got != want => {
                return Err(format!(
                    "{what}
  left: {got}
 right: {want}"
                ));
            }
            (Ok(Reply::Value(_)), Ok(Reply::Value(_))) => {}
            (Err(want), Err(got)) if format!("{got:?}") != format!("{want:?}") => {
                return Err(format!(
                    "{what}
  left: {got:?}
 right: {want:?}"
                ));
            }
            (Err(_), Err(_)) => {}
            (want, got) => return Err(format!("{what}: {got:?} against {want:?}")),
        }
    }
    Ok(newest)
}

/// Every call shape against `threads`' views of `big`, and the sizes around the tail's boundaries.
async fn compare(label: &str, stores: &[(&str, Arc<dyn ThreadStore>)], tokens: LaneTokens) {
    let cases = compare_cases();
    use futures::StreamExt;
    let total = cases.len();
    let mut histories = HashMap::new();
    for (id, _) in &cases {
        if !histories.contains_key(id) {
            histories.insert(id.clone(), whole_rows(&stores[0].1, tokens, id).await.expect("the whole history"));
        }
    }
    let histories = &histories;
    let outcomes: Vec<Result<Option<usize>, String>> =
        futures::stream::iter(cases).map(|(id, shape)| compare_case(label, stores, tokens, &histories[&id], id, shape)).buffer_unordered(16).collect().await;
    eprintln!("{label}: {total} cases compared");
    let failed: Vec<&String> = outcomes.iter().filter_map(|outcome| outcome.as_ref().err()).collect();
    assert!(
        failed.is_empty(),
        "{} of {total} cases differ:
{}",
        failed.len(),
        failed.iter().map(|f| f.as_str()).collect::<Vec<_>>().join(
            "
"
        )
    );
    let newest = outcomes.iter().find_map(|outcome| outcome.as_ref().ok().copied().flatten()).expect("the newest row's case ran");
    // The newest row's page reads the first tail only, not the 700 rows.
    assert_eq!(newest, 128, "{label}");
}

/// The rows asked for and whether they are all the history: exactly the stored rows is all of it, one more is not.
async fn completeness(stores: &[(&str, Arc<dyn ThreadStore>)], tokens: LaneTokens) {
    for (path, store) in stores {
        for (rows, want, complete) in
            [(128, 128, true), (129, 128, false), (200, 200, true), (201, 200, false), (256, 256, true), (257, 256, false), (200, 201, true), (200, 1, false)]
        {
            let (store, thread) = (store.clone(), ThreadId::from(format!("n{rows}").as_str()));
            let (_, got, all) = tokens
                .interactive_io
                .submit(&CancellationToken::new(), move |lane| store.history_tail(lane, &thread, want))
                .expect("lane")
                .await
                .expect("job ran")
                .expect("tail");
            assert_eq!((got.len(), all), (want.min(rows), complete), "{path}: {want} of {rows} stored rows");
        }
    }
}

/// A page of `thread/items/list` decided from the newest rows equals the page of the whole history, for every call shape,
/// through the store's `history_tail` and the trait's default one, over a thread held open by its writer and over the same
/// thread stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_from_the_newest_rows_equals_the_page_of_the_whole_history() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = Arc::new(
        StoreThreads::over_data_dir(data.path(), index_over(data.path(), tokens).await, Arc::new(MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("the thread store"),
    );
    let real: Arc<dyn ThreadStore> = threads.clone();
    let default = DefaultTail::over(&threads);
    let mut stores = [("store", real), ("default", default)];
    let mut live = vec![create(&threads, tokens, "big", big()).await];
    for n in [128, 129, 200, 201, 256, 257] {
        live.push(create(&threads, tokens, &format!("n{n}"), plain(n)).await);
    }
    completeness(&stores, tokens).await;
    compare("live", &stores, tokens).await;
    // The writers gone: the same threads, stored.
    drop(live);
    stores[1].1 = DefaultTail::over(&threads);
    completeness(&stores, tokens).await;
    compare("stored", &stores, tokens).await;
}

/// A user message row (the model's own, not a display row) carrying the submission id it was sent under.
fn prompt_message(iid: &str, submission: &str, kind: &str) -> CommitRecord {
    let body = json!({ "role": "user", "content": "hi", "meta": { "transcript": { "clientSubmissionId": submission } } });
    match kind {
        "amend" => commit(json!({"k":"amend","iid":iid,"refs":[],"body":{"inline":body}})),
        _ => commit(json!({"k":"item","iid":iid,"form":"message","model":true,"visible":true,"prompt":{"inline":"hi"},"refs":[],"body":{"inline":body}})),
    }
}

/// An older user row amended to name submission `X`, which a row far newer (more than a tail's 128 records away) already
/// shows: the cursor `X` is decided by the same row as by the whole history, which takes the older amended one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cursor_naming_an_amended_older_row_and_a_newer_one_picks_the_row_the_whole_history_does() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = Arc::new(
        StoreThreads::over_data_dir(data.path(), index_over(data.path(), tokens).await, Arc::new(MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("the thread store"),
    );
    let real: Arc<dyn ThreadStore> = threads.clone();
    let default = DefaultTail::over(&threads);
    let stores = [("store", real), ("default", default)];
    let mut rows = vec![prompt_message("m0", "old", "item")];
    rows.extend((0..300).map(|i| assistant(i, "t0", true)));
    rows.push(user("n1", "X", "t1"));
    rows.extend((300..310).map(|i| assistant(i, "t1", true)));
    rows.push(prompt_message("m0", "X", "amend"));
    let live = create(&threads, tokens, "amended", rows).await;
    let id = ThreadId::from("amended");
    for cursor in ["X", "old", "m0", "n1", "a5"] {
        for direction in ["desc", "asc"] {
            let shape = json!({ "threadId": id, "limit": 3, "cursor": cursor, "sortDirection": direction });
            let want = whole(&stores[0].1, tokens, &id, &shape).await;
            for (path, store) in &stores {
                let (got, _) = tailed(store, tokens, &id, &shape).await;
                let what = format!("{path}: {shape}");
                match (&want, got) {
                    (Ok(Reply::Value(want)), Ok(Reply::Value(got))) => assert_eq!(&got, want, "{what}"),
                    (Err(want), Err(got)) => assert_eq!(format!("{got:?}"), format!("{want:?}"), "{what}"),
                    (want, got) => panic!("{what}: {got:?} against {want:?}"),
                }
            }
        }
    }
    drop(live);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_scan_survives_other_writes_but_rejects_unprojected_changes_to_its_own_log() {
    use mixdog_core_base::support::on_lane_wait;

    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = Arc::new(
        StoreThreads::over_data_dir(data.path(), index_over(data.path(), tokens).await, Arc::new(MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("the thread store"),
    );
    let scanned = create(&threads, tokens, "scan-turns", plain(40)).await;
    let other = create(&threads, tokens, "other-turns", plain(1)).await;
    threads.projected().await;
    let cancel = CancellationToken::new();
    let chunk = |after| {
        let (threads, read_cancel) = (threads.clone(), cancel.clone());
        on_lane_wait(tokens.interactive_io, &cancel, move |lane| threads.turn_history_chunk(lane, &ThreadId::from("scan-turns"), after, &read_cancel))
    };
    let first = chunk(None).await.expect("job").expect("read").expect("initial chunk");
    let (held, release) = threads.hold_index();
    held.await.expect("index held");
    on_lane_wait(tokens.durability_io, &cancel, move |lane| {
        other.lock().expect("log").commit(lane, &[assistant(1, "t0", true)]).expect("unrelated write");
    })
    .await
    .expect("job");
    let result = chunk(Some(first.next.expect("more history"))).await.expect("job").expect("read");
    assert!(result.as_ref().is_some_and(|page| !page.records.is_empty()), "the unrelated write must not invalidate this scan");
    on_lane_wait(tokens.durability_io, &cancel, move |lane| {
        scanned.lock().expect("log").commit(lane, &[assistant(40, "t0", true)]).expect("same-thread write");
    })
    .await
    .expect("job");
    let stale = chunk(Some(result.expect("next chunk").next.expect("more history"))).await.expect("job").expect("read");
    assert!(stale.is_none(), "the old scan cannot continue after a same-thread write");
    assert!(chunk(None).await.expect("job").expect("read").is_none(), "an unprojected append cannot start a new scan");
    drop(release);
    threads.projected().await;
    let refreshed = chunk(None).await.expect("job").expect("read").expect("new scan");
    assert_eq!(refreshed.records.first().map(|row| row.iid.as_str()), Some("a40"));
}

/// A model message row of a turn.
fn turn_message(iid: &str, turn: &str) -> CommitRecord {
    let body = json!({ "role": "assistant", "content": format!("text of {iid}") });
    commit(json!({"k":"item","iid":iid,"turn":turn,"form":"message","model":true,"visible":true,"refs":[],"body":{"inline":body}}))
}

/// A turn's end is shown archived only when no message of its turn is left, whichever of them the page holds: a page
/// read on from a dropped message holds that message and the turn's end, not the earlier message the compaction kept,
/// and shows the end as the whole history does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turns_end_is_archived_by_its_whole_turn_whatever_the_page_holds() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = Arc::new(
        StoreThreads::over_data_dir(data.path(), index_over(data.path(), tokens).await, Arc::new(MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("the thread store"),
    );
    let store: Arc<dyn ThreadStore> = threads.clone();
    let kept = json!({ "iid": "s", "body": { "role": "assistant", "content": "text of s" } });
    let rows = vec![
        turn_message("s", "t1"),
        turn_message("d", "t1"),
        row("e", "t1", true, json!({ "kind": "assistant", "id": "e", "text": "the end of t1" })),
        commit(json!({"k":"compacted","cid":"c1","dropped_count":1,"replacement":{"inline":[kept]}})),
        turn_message("z", "t2"),
    ];
    let live = create(&threads, tokens, "kept-turn", rows).await;
    let id = ThreadId::from("kept-turn");
    let archived = |row: &Value| serde_json::to_string(row).expect("a row").contains("\"archived\":true");
    for (cursor, direction) in [("d", "asc"), ("s", "asc"), ("z", "desc")] {
        let shape = json!({ "threadId": id, "limit": 5, "cursor": cursor, "sortDirection": direction });
        let Ok(Reply::Value(want)) = whole(&store, tokens, &id, &shape).await else { panic!("the whole history answers {shape}") };
        let (got, _) = tailed(&store, tokens, &id, &shape).await;
        let Ok(Reply::Value(got)) = got else { panic!("a page of {shape}") };
        assert_eq!(got, want, "{shape}");
        let end = got["data"].as_array().expect("rows").iter().find(|row| row["id"] == "e").expect("the turn's end");
        assert!(!archived(end), "{shape}: {end}");
    }
    // The compaction did drop the message the forward page starts from.
    let Ok(Reply::Value(page)) = whole(&store, tokens, &id, &json!({ "threadId": id, "limit": 5, "cursor": "s", "sortDirection": "asc" })).await else {
        panic!("the whole history")
    };
    assert!(archived(&page["data"][0]), "{}", page["data"][0]);
    drop(live);
}

/// One stored page of `thread`, as its job answers it.
async fn stored_page(threads: &Arc<StoreThreads>, tokens: LaneTokens, thread: &str, at: PageAt) -> PageRead {
    let (threads, id) = (threads.clone(), ThreadId::from(thread));
    tokens
        .interactive_io
        .submit(&CancellationToken::new(), move |lane| {
            threads.history_page(lane, &id, &PageAsk { at, records: 128 }, &ReadCtl::untraced(CancellationToken::new()))
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("a page read")
}

async fn rewind(log: &Log, tokens: LaneTokens, to: u64) {
    let log = log.clone();
    LaneToken::submit(tokens.durability_io, &CancellationToken::new(), move |lane| {
        log.lock().expect("log").commit(lane, &[commit(json!({"k":"rewind","to_ordinal":to,"reason":"edit"}))]).expect("appended");
    })
    .expect("lane")
    .await
    .expect("job ran");
}

/// A rewind that reaches the index after a page read looked at its revision and before it read its rows: the read gives
/// no page (its rows would be of the new history under the old revision and cut) and is asked again, and then reads the
/// rewound history.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_read_a_rewind_lands_in_is_asked_again() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = Arc::new(
        StoreThreads::over_data_dir(data.path(), index_over(data.path(), tokens).await, Arc::new(MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("the thread store"),
    );
    let log = create(&threads, tokens, "rewound-under", plain(10)).await;
    threads.projected().await;
    let (reached, at_rows) = std::sync::mpsc::channel::<()>();
    let (landed, go_on) = std::sync::mpsc::channel::<()>();
    threads.hold_page_read(move || {
        reached.send(()).expect("the test waits");
        tokio::task::block_in_place(|| go_on.recv()).expect("the rewind landed");
    });
    let rewinding = {
        let (threads, log) = (threads.clone(), log.clone());
        tokio::spawn(async move {
            tokio::task::spawn_blocking(move || at_rows.recv()).await.expect("joined").expect("the read reached its rows");
            rewind(&log, tokens, 6).await;
            threads.projected().await;
            landed.send(()).expect("the read waits");
        })
    };
    let first = stored_page(&threads, tokens, "rewound-under", PageAt::Oldest).await;
    rewinding.await.expect("the rewind");
    assert!(matches!(first, PageRead::Held(HeldBy::Index { .. })), "a page read across a rewind gave rows");
    let PageRead::Rows(page) = stored_page(&threads, tokens, "rewound-under", PageAt::Oldest).await else { panic!("the rewound history is read") };
    assert_eq!(page.records.iter().map(|record| record.iid.as_str().to_owned()).collect::<Vec<_>>(), ["a0", "a1", "a2", "a3", "a4"]);
}

/// A rewind in the log that the index has not taken: a page read gives its worker back however often it is asked, the wait
/// it names ends when the rewind's projection is answered, and the page is then of the rewound history.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_behind_a_durable_rewind_waits_for_its_projection() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = Arc::new(
        StoreThreads::over_data_dir(data.path(), index_over(data.path(), tokens).await, Arc::new(MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("the thread store"),
    );
    let log = create(&threads, tokens, "rewound-behind", plain(10)).await;
    threads.projected().await;
    let (held, release) = threads.hold_index();
    held.await.expect("index held");
    rewind(&log, tokens, 6).await;
    let mut held = None;
    for asked in 0..6 {
        match stored_page(&threads, tokens, "rewound-behind", PageAt::Newest).await {
            PageRead::Held(by @ HeldBy::Index { behind: Some(_) }) => held = Some(by),
            _ => panic!("asked {asked} times, the read did not wait for the index"),
        }
    }
    let mut settled = std::pin::pin!(threads.page_held(&held.expect("a wait")));
    assert!(futures::poll!(settled.as_mut()).is_pending(), "the rewind's projection is not answered yet");
    drop(release);
    settled.await.expect("the projection is answered");
    let PageRead::Rows(page) = stored_page(&threads, tokens, "rewound-behind", PageAt::Newest).await else { panic!("the rewound history is read") };
    assert_eq!(page.records.len(), 5);
}

type SyncHold = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

/// A test's hold on the sync of the next batch that carries a rewind.
static REWIND_SYNC: Mutex<Option<SyncHold>> = Mutex::new(None);

/// The sync of a batch that carries a rewind, once a test holds it: said to the test, held until the test lets go, then
/// failed as a disk fails it. The rewind's frame is in the log from the write before this to the rollback after it.
fn fail_held_rewind_sync(step: AppendStep, records: &[Record]) -> std::io::Result<()> {
    if step != AppendStep::Sync || !records.iter().any(|record| matches!(record, Record::Rewind(_))) {
        return Ok(());
    }
    let Some((reached, go_on)) = REWIND_SYNC.lock().expect("hold").take() else { return Ok(()) };
    reached.send(()).expect("the test waits");
    // A test's lane job runs on the thread that submits it: the wait gives that runtime worker's tasks to another.
    tokio::task::block_in_place(|| go_on.recv()).expect("the test lets go");
    Err(std::io::Error::other("EIO: injected"))
}

/// A rewind whose frame is written and whose sync then fails: a page read meanwhile gives no page of a log that holds
/// the frame (it would be of a history no one was told exists), the wait it names ends when the append has rolled the
/// frame back, though the index was sent nothing and answers nothing, and the page is then of the history as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_met_a_rewind_whose_sync_failed_answers_after_its_rollback() {
    mixdog_store::fsio::set_append_hook(fail_held_rewind_sync);
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = Arc::new(
        StoreThreads::over_data_dir(data.path(), index_over(data.path(), tokens).await, Arc::new(MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("the thread store"),
    );
    let log = create(&threads, tokens, "rolled-back", plain(10)).await;
    threads.projected().await;
    let (reached, at_sync) = std::sync::mpsc::channel::<()>();
    let (let_go, go_on) = std::sync::mpsc::channel::<()>();
    *REWIND_SYNC.lock().expect("hold") = Some((reached, go_on));
    // On a task of its own: the append stops at its sync on the thread that submitted it.
    let rewinding = {
        let log = log.clone();
        tokio::spawn(async move {
            LaneToken::submit(tokens.durability_io, &CancellationToken::new(), move |lane| {
                log.lock().expect("log").commit(lane, &[commit(json!({"k":"rewind","to_ordinal":6,"reason":"edit"}))]).is_err()
            })
            .expect("lane")
            .await
            .expect("job ran")
        })
    };
    tokio::task::spawn_blocking(move || at_sync.recv()).await.expect("joined").expect("the rewind reached its sync");
    let PageRead::Held(by) = stored_page(&threads, tokens, "rolled-back", PageAt::Newest).await else {
        panic!("a page was read from a log that holds a rewind not yet synced")
    };
    let mut wait = std::pin::pin!(threads.page_held(&by));
    assert!(futures::poll!(wait.as_mut()).is_pending(), "the rewind's append still runs: {by:?}");
    let_go.send(()).expect("the append waits");
    assert!(rewinding.await.expect("the rewind's task"), "the rewind's sync failed");
    mixdog_rt::time::timeout(std::time::Duration::from_secs(30), wait)
        .await
        .unwrap_or_else(|_| panic!("the page still waits after the rollback: {by:?}"))
        .expect("nothing stopped");
    let PageRead::Rows(page) = stored_page(&threads, tokens, "rolled-back", PageAt::Newest).await else { panic!("the history is read as it was") };
    assert_eq!(page.records.len(), 10);
    // The request's read of the same thread, through its own waits.
    let store: Arc<dyn ThreadStore> = threads.clone();
    let id = ThreadId::from("rolled-back");
    let (got, _) = tailed(&store, tokens, &id, &json!({ "threadId": id, "limit": 20 })).await;
    let Ok(Reply::Value(got)) = got else { panic!("a page") };
    assert_eq!(got["data"].as_array().map(Vec::len), Some(10));
}

/// [`create`] with `rows` committed 100 at a time, as a running session writes them, so the log carries its checkpoints.
async fn create_batched(threads: &Arc<StoreThreads>, tokens: LaneTokens, thread: &str, rows: Vec<CommitRecord>) -> Log {
    let (threads, thread) = (threads.clone(), ThreadId::from(thread));
    let session = commit(json!({"k":"session","v":2,"id":thread.as_str(),"log_id":LOG_ID,"header":{"inline":{"title":"t"}}}));
    LaneToken::submit(tokens.durability_io, &CancellationToken::new(), move |lane| {
        let (mut log, _) = threads.create_log(lane, &thread, &session).expect("created");
        for batch in rows.chunks(100) {
            log.commit(lane, batch).expect("appended");
        }
        Arc::new(Mutex::new(log))
    })
    .expect("lane")
    .await
    .expect("job ran")
}

/// A row of a long session: about 300 bytes of text; every 25th row a user prompt, a new turn every 20 rows.
fn long_row(i: usize) -> CommitRecord {
    let turn = format!("t{}", i / 20);
    if i % 25 == 0 {
        return user(&format!("u{i}"), &format!("s{i}"), &turn);
    }
    let id = format!("a{i}");
    row(&id, &turn, true, json!({ "kind": "assistant", "id": id, "text": format!("{i} {}", "lorem ipsum dolor sit amet ".repeat(11)) }))
}

/// Opening a long session (the newest page) and paging back through it (three older pages, each by the previous page's
/// `nextCursor`) reads rows in proportion to the page, not to the session: the rows the store reads from its index and
/// from the log are counted per call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opening_and_paging_a_long_history_reads_rows_in_proportion_to_the_page() {
    const LIMIT: usize = 50;
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = Arc::new(
        StoreThreads::over_data_dir(data.path(), index_over(data.path(), tokens).await, Arc::new(MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("the thread store"),
    );
    let store: Arc<dyn ThreadStore> = threads.clone();
    let mut live = Vec::new();
    let mut over = Vec::new();
    for total in [1_000usize, 14_000] {
        let name = format!("long{total}");
        live.push(create_batched(&threads, tokens, &name, (0..total).map(long_row).collect()).await);
        let id = ThreadId::from(name.as_str());
        let mut cursor: Option<String> = None;
        for call in 0..4 {
            let mut shape = json!({ "threadId": id, "limit": LIMIT });
            if let Some(cursor) = &cursor {
                shape["cursor"] = json!(cursor);
            }
            let (got, _) = tailed(&store, tokens, &id, &shape).await;
            let read = mixdog_store::read_count::take(&name);
            let Reply::Value(page) = got.expect("a page") else { panic!("a value") };
            assert_eq!(page["data"].as_array().map(Vec::len), Some(LIMIT), "{name} call {call}");
            if read > (8 * LIMIT) as u64 {
                over.push(format!("{name} call {call} read {read} rows for a page of {LIMIT}"));
            }
            cursor = page["nextCursor"].as_str().map(str::to_owned);
        }
    }
    assert!(over.is_empty(), "{over:#?}");
}

/// A visible tool-result message: indexed by SQLite (`visible = 1`) and read from the log, but producing zero shown
/// rows in `thread/items/list` (`Shown::Update` is filtered out by `RecordTranscript::rows_as`).
fn tool_result(iid: &str, turn: &str, call_id: &str) -> CommitRecord {
    let body = json!({ "role": "tool", "content": format!("payload for {call_id}"), "toolCallId": call_id });
    commit(json!({"k":"item","iid":iid,"turn":turn,"role":"tool","form":"message","model":true,"visible":true,"refs":[],"body":{"inline":body}}))
}

fn compaction_divider(cid: &str, at: i64) -> CommitRecord {
    commit(json!({"k":"compacted","cid":cid,"at":at,"dropped_count":0,
        "replacement":{"inline":[{"iid":format!("sum-{cid}"),"body":{"role":"user","content":"summary"}}]}}))
}

/// `total` visible records where every `every`th record is a shown assistant row (`a{i}`) and the rest are zero-row
/// tool-result records (`r{i}`). Optional `(after_index, cid)` entries insert compaction dividers right after record
/// `after_index` to exercise divider handoff across incremental fetch boundaries.
fn sparse_history(total: usize, every: usize, dividers: &[(usize, &str)]) -> Vec<CommitRecord> {
    let mut rows = Vec::with_capacity(total + dividers.len());
    for i in 0..total {
        let turn = format!("t{}", i / 40);
        if i % every == 0 {
            rows.push(assistant(i, &turn, true));
        } else {
            rows.push(tool_result(&format!("r{i}"), &turn, &format!("call{i}")));
        }
        for &(after, cid) in dividers {
            if after == i {
                rows.push(compaction_divider(cid, (i as i64) + 1));
            }
        }
    }
    rows
}

/// Like [`tailed`], also returning the sequence of `(PageAt, records)` fetches issued by `list_from_tail`.
async fn tailed_fetches(store: &Arc<dyn ThreadStore>, tokens: LaneTokens, id: &ThreadId, params: &Value) -> (Result<Reply, CoreError>, Vec<(PageAt, usize)>) {
    let transcript: Arc<dyn Transcript> = Arc::new(RecordTranscript::new());
    let fetches = std::cell::RefCell::new(Vec::new());
    let ctl = ReadCtl::untraced(CancellationToken::new());
    let got = list_from_tail(id, &serde_json::from_value(params.clone()).expect("params"), |at, n| {
        fetches.borrow_mut().push((at.clone(), n));
        let (store, transcript, id, ctl) = (store.clone(), transcript.clone(), id.clone(), ctl.clone());
        async move { page(&store, &transcript, lanes(tokens), &id, at, n, &ctl).await }
    })
    .await;
    (got, fetches.into_inner())
}

/// Defect caught: splicing incremental chunks across a history revision change (`rev` incremented between fetches)
/// would mix rows from different revisions instead of restarting cleanly at the new revision.
#[tokio::test]
async fn incremental_walk_restarts_cleanly_when_history_revision_changes() {
    use super::reads::Edge;
    use super::reads::Window;
    use super::seams::LineageWatermark;
    use super::seams::PageWatermark;

    let item = |id: &str| {
        let mut row = ThreadItem::AgentMessage {
            id: mixdog_core_api::ids::ItemId::from(id),
            text: mixdog_protocol::MaybeBlob::Inline(id.to_owned()),
            imported_tool_runs: Vec::new(),
            meta: mixdog_protocol::ItemMeta::default(),
        };
        super::reads::mark_history_position(&mut row, id, 0);
        (row, 32usize)
    };
    let wm = |rev: u64| {
        Some(PageWatermark {
            rewrite: 0,
            rev,
            base_cut: None,
            lineage: vec![LineageWatermark { session: "rev-bump".into(), end: None, log_epoch: 1, projected: 0 }],
        })
    };
    let id = ThreadId::from("rev-bump");
    let params = serde_json::from_value(json!({ "threadId": id, "limit": 2 })).expect("params");
    let calls = std::cell::RefCell::new(Vec::new());
    let step = std::cell::Cell::new(0usize);
    let reply = list_from_tail(&id, &params, |at, n| {
        calls.borrow_mut().push((at.clone(), n));
        let cur = step.get();
        step.set(cur + 1);
        let win = match cur {
            0 => Window {
                rev: 1,
                rows: vec![item("old-tail")],
                units: Vec::new(),
                named_rows: 0..0,
                reaches_start: false,
                reaches_end: true,
                named: 1,
                iids: Vec::new(),
                texts: Vec::new(),
                boundaries: Vec::new(),
                oldest_edge: Some(Edge { iid: "old-tail".into(), ordinal: Some(10) }),
                newest_edge: Some(Edge { iid: "old-tail".into(), ordinal: Some(10) }),
                first_rows: 0..1,
                last_rows: 0..1,
                leading_dividers: Vec::new(),
                boundary_dividers: Vec::new(),
                watermark: wm(1),
            },
            1 => Window {
                rev: 2,
                rows: vec![item("stale-prefix")],
                units: Vec::new(),
                named_rows: 0..0,
                reaches_start: true,
                reaches_end: false,
                named: 1,
                iids: Vec::new(),
                texts: Vec::new(),
                boundaries: Vec::new(),
                oldest_edge: Some(Edge { iid: "stale-prefix".into(), ordinal: Some(1) }),
                newest_edge: Some(Edge { iid: "old-tail".into(), ordinal: Some(10) }),
                first_rows: 0..1,
                last_rows: 0..0,
                leading_dividers: Vec::new(),
                boundary_dividers: Vec::new(),
                watermark: wm(2),
            },
            _ => Window {
                rev: 2,
                rows: vec![item("new-1"), item("new-2")],
                units: Vec::new(),
                named_rows: 0..0,
                reaches_start: true,
                reaches_end: true,
                named: 1,
                iids: Vec::new(),
                texts: Vec::new(),
                boundaries: Vec::new(),
                oldest_edge: Some(Edge { iid: "new-1".into(), ordinal: Some(1) }),
                newest_edge: Some(Edge { iid: "new-2".into(), ordinal: Some(2) }),
                first_rows: 0..1,
                last_rows: 1..2,
                leading_dividers: Vec::new(),
                boundary_dividers: Vec::new(),
                watermark: wm(2),
            },
        };
        async move { Ok(Some(win)) }
    })
    .await
    .expect("restarted page");

    let Reply::Value(page) = reply else { panic!("value reply") };
    let ids: Vec<&str> = page["data"].as_array().expect("data").iter().map(|row| row["id"].as_str().expect("id")).collect();
    assert_eq!(ids, ["new-1", "new-2"]);
    let calls = calls.into_inner();
    assert_eq!(calls, vec![(PageAt::Newest, 128), (PageAt::Before("h1:0:old-tail".into()), 128), (PageAt::Newest, 256)]);
}

fn divider_ids(row: &Value) -> Vec<&str> {
    row.pointer("/meta/ext/dividersAfter")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(|item| item.get("id").and_then(Value::as_str)).collect())
        .unwrap_or_default()
}

/// Defect caught: deduplication and `dividersAfter` handoff when the chunk boundary record itself emits shown rows
/// (`drop_prefix > 0` in `append_newer` and `last_rows.start` truncation in `prepend_older`) must neither duplicate the
/// boundary row nor drop dividers attached to it or to following zero-row records.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shown_row_chunk_boundary_deduplicates_and_carries_dividers_in_both_directions() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = Arc::new(
        StoreThreads::over_data_dir(data.path(), index_over(data.path(), tokens).await, Arc::new(MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("the thread store"),
    );
    let store: Arc<dyn ThreadStore> = threads.clone();
    let name = "sparse-shown-edge";
    let id = ThreadId::from(name);

    // 1,200 visible records with shown rows at `i % 4 == 0`:
    // - older (`limit = 151`, `first = 152`): boundaries land on shown rows `a1048` and `a896`;
    // - newer from oldest (`limit = 152`, `first = 153`): first boundary lands on shown row `a152` (with dividers
    //   both directly after `a152` and after the immediately following zero-row record `r153`);
    // - newer from cursor `a100` (`limit = 151`, `first = 152`): boundaries land on shown rows `a252` and `a404`.
    let _live = create_batched(
        &threads,
        tokens,
        name,
        sparse_history(
            1_200,
            4,
            &[
                (152, "c-newer-edge"),
                (153, "c-newer-zero"),
                (252, "c-mid-b0"),
                (404, "c-mid-b1"),
                (896, "c-older-b1"),
                (1047, "c-older-pre"),
                (1048, "c-older-b0"),
            ],
        ),
    )
    .await;

    // Older direction: shown boundaries `a1048` and `a896`.
    {
        let shape = json!({ "threadId": id, "limit": 151, "sortDirection": "desc" });
        let Ok(Reply::Value(want)) = whole(&store, tokens, &id, &shape).await else { panic!("whole older shown-edge page") };
        let (got, fetches) = tailed_fetches(&store, tokens, &id, &shape).await;
        let Ok(Reply::Value(got)) = got else { panic!("tailed older shown-edge page") };
        assert_eq!(got, want, "older shown-row boundary page must match whole history byte-for-byte");
        assert_eq!(fetches.len(), 3, "expected 3 fetches: {fetches:?}");
        assert_eq!(fetches[0], (PageAt::Newest, 152));
        assert_eq!(fetches[1], (PageAt::Before("h1:0:a1048".to_owned()), 152));
        assert_eq!(fetches[2], (PageAt::Before("h1:0:a896".to_owned()), 304));
        let rows = got["data"].as_array().expect("data rows");
        assert_eq!(rows.iter().filter(|row| row["id"] == "a1048").count(), 1);
        assert_eq!(rows.iter().filter(|row| row["id"] == "a896").count(), 1);
        let row_of = |row_id: &str| rows.iter().find(|row| row["id"] == row_id).expect("boundary row");
        assert_eq!(divider_ids(row_of("a1048")), vec!["divider:c-older-b0"]);
        assert_eq!(divider_ids(row_of("a1044")), vec!["divider:c-older-pre"]);
        assert_eq!(divider_ids(row_of("a896")), vec!["divider:c-older-b1"]);
    }

    // Newer direction from oldest: shown boundary `a152` exercises `drop_prefix > 0` and carries dividers from both
    // `a152` itself and the following zero-row record `r153`.
    {
        let shape = json!({ "threadId": id, "limit": 152, "sortDirection": "asc" });
        let Ok(Reply::Value(want)) = whole(&store, tokens, &id, &shape).await else { panic!("whole newer shown-edge page") };
        let (got, fetches) = tailed_fetches(&store, tokens, &id, &shape).await;
        let Ok(Reply::Value(got)) = got else { panic!("tailed newer shown-edge page") };
        assert_eq!(got, want, "newer shown-row boundary page must match whole history byte-for-byte");
        assert!(fetches.len() >= 3, "expected incremental fetches: {fetches:?}");
        assert_eq!(fetches[0], (PageAt::Oldest, 153));
        assert_eq!(fetches[1], (PageAt::After("h1:0:a152".to_owned()), 153));
        let rows = got["data"].as_array().expect("data rows");
        assert_eq!(rows.iter().filter(|row| row["id"] == "a152").count(), 1);
        let a152 = rows.iter().find(|row| row["id"] == "a152").expect("a152 row");
        assert_eq!(divider_ids(a152), vec!["divider:c-newer-edge", "divider:c-newer-zero"]);
    }

    // Newer direction from cursor `a100`: both continuation boundaries (`a252` and `a404`) are shown rows with dividers.
    {
        let shape = json!({ "threadId": id, "limit": 151, "cursor": "a100", "sortDirection": "asc" });
        let Ok(Reply::Value(want)) = whole(&store, tokens, &id, &shape).await else { panic!("whole middle newer shown-edge page") };
        let (got, fetches) = tailed_fetches(&store, tokens, &id, &shape).await;
        let Ok(Reply::Value(got)) = got else { panic!("tailed middle newer shown-edge page") };
        assert_eq!(got, want, "cursor-in-middle newer shown-row boundary page must match whole history byte-for-byte");
        assert_eq!(fetches.len(), 3, "expected 3 fetches: {fetches:?}");
        assert_eq!(fetches[0], (PageAt::After("a100".to_owned()), 152));
        assert_eq!(fetches[1], (PageAt::After("h1:0:a252".to_owned()), 152));
        assert_eq!(fetches[2], (PageAt::After("h1:0:a404".to_owned()), 304));
        let rows = got["data"].as_array().expect("data rows");
        assert_eq!(rows.iter().filter(|row| row["id"] == "a252").count(), 1);
        assert_eq!(rows.iter().filter(|row| row["id"] == "a404").count(), 1);
        let row_of = |row_id: &str| rows.iter().find(|row| row["id"] == row_id).expect("boundary row");
        assert_eq!(divider_ids(row_of("a252")), vec!["divider:c-mid-b0"]);
        assert_eq!(divider_ids(row_of("a404")), vec!["divider:c-mid-b1"]);
    }
}

/// Defect caught: a record appended to the log but not yet projected into the SQLite index leaves `log_epoch` already
/// advanced while index reads still serve the pre-append snapshot; without tracking in-flight/settled index projections
/// in `PageRows::watermark`, `PageWalk` could splice pre-append and post-append snapshots.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unprojected_append_between_chunks_never_splices_snapshots() {
    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let threads = Arc::new(
        StoreThreads::over_data_dir(data.path(), index_over(data.path(), tokens).await, Arc::new(MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("the thread store"),
    );
    let store: Arc<dyn ThreadStore> = threads.clone();
    let transcript: Arc<dyn Transcript> = Arc::new(RecordTranscript::new());
    let sparse_model_rows = || -> Vec<CommitRecord> {
        (0..600)
            .map(|i| {
                let turn = format!("t{}", i / 40);
                if i % 4 == 0 { turn_message(&format!("m{i}"), &turn) } else { tool_result(&format!("r{i}"), &turn, &format!("call{i}")) }
            })
            .collect()
    };
    let compaction = |cid: &str| {
        commit(json!({
            "k": "compacted",
            "cid": cid,
            "at": 999,
            "dropped_count": 600,
            "replacement": { "inline": [{ "iid": format!("sum-{cid}"), "body": { "role": "user", "content": "summary" } }] }
        }))
    };

    // (a) Append lands unprojected during chunk 1 (behind `hold_index`) and projects before chunk 2: chunk 1 must
    // withhold its watermark, and a direct `history_page` while the record is on disk yet unprojected must also return
    // `watermark == None`, so `PageWalk` never continues incrementally from chunk 1.
    {
        let name = "unproj-during-first";
        let live = create_batched(&threads, tokens, name, sparse_model_rows()).await;
        threads.projected().await;
        let id = ThreadId::from(name);
        let shape = json!({ "threadId": id, "limit": 150, "sortDirection": "desc" });
        let params = serde_json::from_value(shape.clone()).expect("params");
        let fetches = std::cell::RefCell::new(Vec::new());
        let ctl = ReadCtl::untraced(CancellationToken::new());

        let got = list_from_tail(&id, &params, |at, n| {
            let call = fetches.borrow().len();
            fetches.borrow_mut().push((at.clone(), n));
            let (threads, store, transcript, id, ctl, live) = (threads.clone(), store.clone(), transcript.clone(), id.clone(), ctl.clone(), live.clone());
            async move {
                if call == 0 {
                    let (in_page_tx, in_page_rx) = tokio::sync::oneshot::channel();
                    let (resume_tx, resume_rx) = std::sync::mpsc::channel();
                    threads.hold_page_read(move || {
                        let _ = in_page_tx.send(());
                        let _ = resume_rx.recv();
                    });
                    let first = tokio::spawn({
                        let (store, transcript, id, ctl) = (store.clone(), transcript.clone(), id.clone(), ctl.clone());
                        async move { page(&store, &transcript, lanes(tokens), &id, at, n, &ctl).await }
                    });
                    in_page_rx.await.expect("chunk 1 entered page_read");
                    let (reached, release_index) = threads.hold_index();
                    reached.await.expect("index held");
                    let record = compaction("c-unproj-first");
                    LaneToken::submit(tokens.durability_io, &CancellationToken::new(), move |lane| {
                        live.lock().expect("log lock").commit(lane, &[record]).expect("compaction appended");
                    })
                    .expect("durability lane")
                    .await
                    .expect("compaction job");
                    let _ = resume_tx.send(());
                    let win = first.await.expect("chunk 1 task")?;
                    assert!(win.as_ref().is_some_and(|w| w.watermark.is_none()), "chunk 1 overlapping an unprojected append must withhold its watermark");
                    // While still on disk and unprojected behind `hold_index`, a fresh `history_page` also sees
                    // `watermark == None` even though `log_epoch` has already settled at its new value.
                    let direct = LaneToken::submit(tokens.interactive_io, &CancellationToken::new(), {
                        let (threads, id, ctl) = (threads.clone(), id.clone(), ctl.clone());
                        move |lane| threads.history_page(lane, &id, &PageAsk { at: PageAt::Newest, records: 16 }, &ctl)
                    })
                    .expect("interactive lane")
                    .await
                    .expect("direct page job")?;
                    let PageRead::Rows(rows) = direct else { panic!("expected rows while unprojected") };
                    assert!(rows.watermark.is_none(), "history_page with an unprojected append must withhold its watermark");
                    drop(release_index);
                    threads.projected().await;
                    Ok(win)
                } else {
                    page(&store, &transcript, lanes(tokens), &id, at, n, &ctl).await
                }
            }
        })
        .await;

        let Ok(Reply::Value(got)) = got else { panic!("{name}: tailed page") };
        let Ok(Reply::Value(want)) = whole(&store, tokens, &id, &shape).await else { panic!("{name}: whole page") };
        assert_eq!(got, want, "{name}: must match single-read page byte-for-byte");
        let rows = got["data"].as_array().expect("data rows");
        assert_eq!(rows.len(), 150);
        assert!(rows.iter().all(|row| row.pointer("/meta/ext/archived") == Some(&json!(true))));
        assert_eq!(divider_ids(rows.last().expect("newest row")), vec!["divider:c-unproj-first"]);
        let fetches = fetches.into_inner();
        assert_eq!(fetches[0], (PageAt::Newest, 151));
        assert_eq!(fetches[1], (PageAt::Newest, 302), "chunk 1 with withheld watermark must not continue with PageAt::Before: {fetches:?}");
        drop(live);
    }

    // (b) Chunk 1 completes with a valid watermark, then an unprojected append lands during chunk 2 (still unprojected
    // when chunk 2 returns): chunk 2 withholds its watermark, so `PageWalk` refuses to splice and restarts cleanly.
    {
        let name = "unproj-during-second";
        let live = create_batched(&threads, tokens, name, sparse_model_rows()).await;
        threads.projected().await;
        let id = ThreadId::from(name);
        let shape = json!({ "threadId": id, "limit": 150, "sortDirection": "desc" });
        let params = serde_json::from_value(shape.clone()).expect("params");
        let fetches = std::cell::RefCell::new(Vec::new());
        let ctl = ReadCtl::untraced(CancellationToken::new());

        let got = list_from_tail(&id, &params, |at, n| {
            let call = fetches.borrow().len();
            fetches.borrow_mut().push((at.clone(), n));
            let (threads, store, transcript, id, ctl, live) = (threads.clone(), store.clone(), transcript.clone(), id.clone(), ctl.clone(), live.clone());
            async move {
                if call == 1 {
                    let (in_page_tx, in_page_rx) = tokio::sync::oneshot::channel();
                    let (resume_tx, resume_rx) = std::sync::mpsc::channel();
                    threads.hold_page_read(move || {
                        let _ = in_page_tx.send(());
                        let _ = resume_rx.recv();
                    });
                    let second = tokio::spawn({
                        let (store, transcript, id, ctl) = (store.clone(), transcript.clone(), id.clone(), ctl.clone());
                        async move { page(&store, &transcript, lanes(tokens), &id, at, n, &ctl).await }
                    });
                    in_page_rx.await.expect("chunk 2 entered page_read");
                    let (reached, release_index) = threads.hold_index();
                    reached.await.expect("index held");
                    let record = compaction("c-unproj-second");
                    LaneToken::submit(tokens.durability_io, &CancellationToken::new(), move |lane| {
                        live.lock().expect("log lock").commit(lane, &[record]).expect("compaction appended");
                    })
                    .expect("durability lane")
                    .await
                    .expect("compaction job");
                    let _ = resume_tx.send(());
                    let win = second.await.expect("chunk 2 task")?;
                    assert!(win.as_ref().is_some_and(|w| w.watermark.is_none()), "chunk 2 overlapping an unprojected append must withhold its watermark");
                    drop(release_index);
                    threads.projected().await;
                    Ok(win)
                } else {
                    page(&store, &transcript, lanes(tokens), &id, at, n, &ctl).await
                }
            }
        })
        .await;

        let Ok(Reply::Value(got)) = got else { panic!("{name}: tailed page") };
        let Ok(Reply::Value(want)) = whole(&store, tokens, &id, &shape).await else { panic!("{name}: whole page") };
        assert_eq!(got, want, "{name}: must match single-read page byte-for-byte");
        let rows = got["data"].as_array().expect("data rows");
        assert_eq!(rows.len(), 150);
        assert!(rows.iter().all(|row| row.pointer("/meta/ext/archived") == Some(&json!(true))));
        assert_eq!(divider_ids(rows.last().expect("newest row")), vec!["divider:c-unproj-second"]);
        let fetches = fetches.into_inner();
        assert!(fetches.len() >= 3, "{name}: expected continuation + restart fetches: {fetches:?}");
        assert_eq!(fetches[0], (PageAt::Newest, 151));
        assert!(matches!(fetches[1], (PageAt::Before(_), 151)));
        assert_eq!(fetches[2].0, PageAt::Newest, "{name}: must restart from PageAt::Newest after unprojected append: {fetches:?}");
        drop(live);
    }
}

/// Defect caught: rewriting a forked thread's ancestor base log (sensitive redaction) leaves the fork's own log epoch
/// and `history_rev` untouched; without covering ancestor base logs and the rewrite generation in `PageRows::watermark`,
/// `PageWalk` would splice pre-redaction rows from chunk 1 with post-redaction rows from chunk 2.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forked_thread_base_rewrite_between_chunks_restarts_and_matches_single_read() {
    use mixdog_services::memory::sensitive::SensitiveStore;

    const SECRET: &str = "482913";
    const BASE_LOG_ID: &str = "4f1c2a9e0b7d3c5a6e8f9012";
    const CHILD_LOG_ID: &str = "4f1c2a9e0b7d3c5a6e8f9013";

    let tokens = mixdog_rt::testing::tokens();
    let data = tempfile::tempdir().expect("data dir");
    let marks = Arc::new(SensitiveStore::default());
    let threads = Arc::new(
        StoreThreads::over_data_dir(data.path(), index_over(data.path(), tokens).await, Arc::new(MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("the thread store"),
    );
    assert!(threads.redact_with(Arc::new(super::store::SensitiveMarksOf::new(marks.clone()))).is_ok());
    let store: Arc<dyn ThreadStore> = threads.clone();
    let transcript: Arc<dyn Transcript> = Arc::new(RecordTranscript::new());
    let fill_secret = json!({ "name": "browser", "arguments": { "action": "fill", "input": { "sensitive": true, "text": SECRET } } });
    let secret_msg = |iid: &str, turn: &str| {
        let body = json!({ "role": "assistant", "content": format!("token {SECRET} in {iid}") });
        commit(json!({"k":"item","iid":iid,"turn":turn,"form":"message","model":true,"visible":true,"refs":[],"body":{"inline":body}}))
    };

    for (suffix, direction, start_at) in [("older", "desc", PageAt::Newest), ("newer", "asc", PageAt::Oldest)] {
        let base_name = format!("fork-base-{suffix}");
        let child_name = format!("fork-child-{suffix}");
        let base_id = ThreadId::from(base_name.as_str());
        let child_id = ThreadId::from(child_name.as_str());

        // 560 sparse records in `base` (140 shown rows carrying `SECRET`) + 40 sparse records in `child` (10 shown rows)
        // = 600 visible records / 150 shown rows, so chunk 1 (151 records) reads across `base` in both directions.
        let base_rows: Vec<CommitRecord> = (0..560)
            .map(|i| {
                let turn = format!("tb{}", i / 40);
                if i % 4 == 0 { secret_msg(&format!("b{i}"), &turn) } else { tool_result(&format!("br{i}"), &turn, &format!("bc{i}")) }
            })
            .collect();
        let child_rows: Vec<CommitRecord> = (0..40)
            .map(|i| {
                let turn = format!("tc{}", i / 40);
                if i % 4 == 0 { turn_message(&format!("c{i}"), &turn) } else { tool_result(&format!("cr{i}"), &turn, &format!("cc{i}")) }
            })
            .collect();

        let (base_log, base_end) = {
            let (threads, base_id) = (threads.clone(), base_id.clone());
            let base_session = commit(json!({"k":"session","v":2,"id":base_id.as_str(),"log_id":BASE_LOG_ID,"header":{"inline":{"title":"base"}}}));
            LaneToken::submit(tokens.durability_io, &CancellationToken::new(), move |lane| {
                let (mut log, _) = threads.create_log(lane, &base_id, &base_session).expect("base created");
                let mut end = 0u64;
                for batch in base_rows.chunks(100) {
                    let ords = log.commit(lane, batch).expect("base appended");
                    end = *ords.last().expect("ordinal") + 1;
                }
                (Arc::new(Mutex::new(log)), end)
            })
            .expect("durability lane")
            .await
            .expect("base job")
        };
        threads.projected().await;

        let _child_log = {
            let (threads, child_id, base_name) = (threads.clone(), child_id.clone(), base_name.clone());
            let child_session = commit(json!({
                "k": "session",
                "v": 2,
                "id": child_id.as_str(),
                "log_id": CHILD_LOG_ID,
                "base": { "session": base_name, "log_id": BASE_LOG_ID, "end_ordinal_exclusive": base_end },
                "header": { "inline": { "title": "child" } }
            }));
            LaneToken::submit(tokens.durability_io, &CancellationToken::new(), move |lane| {
                let (mut log, _) = threads.create_log(lane, &child_id, &child_session).expect("child created");
                log.commit(lane, &child_rows).expect("child appended");
                Arc::new(Mutex::new(log))
            })
            .expect("durability lane")
            .await
            .expect("child job")
        };
        threads.projected().await;

        let shape = json!({ "threadId": child_id, "limit": 150, "sortDirection": direction });
        let params = serde_json::from_value(shape.clone()).expect("params");
        let fetches = std::cell::RefCell::new(Vec::new());
        let rewritten = std::cell::Cell::new(false);
        let ctl = ReadCtl::untraced(CancellationToken::new());
        let child_epoch_before = mixdog_store::log_epoch::settled(child_id.as_str());

        let got = list_from_tail(&child_id, &params, |at, n| {
            let call = fetches.borrow().len();
            fetches.borrow_mut().push((at.clone(), n));
            let do_rewrite = call == 1 && !rewritten.replace(true);
            let (store, transcript, child_id, base_name, base_log, marks, fill_secret, ctl) =
                (store.clone(), transcript.clone(), child_id.clone(), base_name.clone(), base_log.clone(), marks.clone(), fill_secret.clone(), ctl.clone());
            async move {
                if do_rewrite {
                    assert!(marks.remember(&base_name, &[fill_secret]));
                    LaneToken::submit(tokens.durability_io, &CancellationToken::new(), move |lane| {
                        base_log.lock().expect("base log lock").redact(lane);
                    })
                    .expect("durability lane")
                    .await
                    .expect("base redact job");
                }
                page(&store, &transcript, lanes(tokens), &child_id, at, n, &ctl).await
            }
        })
        .await;

        assert_eq!(
            mixdog_store::log_epoch::settled(child_id.as_str()),
            child_epoch_before,
            "{suffix}: rewriting the base log must not move the fork's own log_epoch"
        );
        let Ok(Reply::Value(got)) = got else { panic!("{suffix}: tailed page") };
        let Ok(Reply::Value(want)) = whole(&store, tokens, &child_id, &shape).await else { panic!("{suffix}: whole page") };
        assert_eq!(got, want, "{suffix}: base-log rewrite between chunks must yield the exact single-read page");
        assert_eq!(got["data"].as_array().map(Vec::len), Some(150));
        assert!(
            !serde_json::to_string(&got).expect("json").contains(SECRET),
            "{suffix}: no unredacted base text from chunk 1 may survive into the returned page"
        );
        let fetches = fetches.into_inner();
        assert!(fetches.len() >= 3, "{suffix}: expected continuation + restart fetches: {fetches:?}");
        assert_eq!(fetches[0], (start_at.clone(), 151));
        assert_eq!(fetches[2], (start_at, 302), "{suffix}: walk must restart from start after base-log rewrite: {fetches:?}");
        drop(base_log);
    }
}
