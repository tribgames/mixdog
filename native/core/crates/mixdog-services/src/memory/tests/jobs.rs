use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_workspace::watcher::FolderWatcher;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::bots::delivery::env::{RetryTimer, SleepRetry};
use crate::memory::conversation::Conversations;
use crate::memory::cycles::requests::{claim_and_mark_scheduled_cycle, consume_cycle_requests};
use crate::memory::cycles::run::{Cycle1Options, Cycle1Runner};
use crate::memory::cycles::scheduler::{CycleScheduler, SchedulerDeps};
use crate::memory::cycles::{Cycle1Llm, Cycle1Request, CycleConfig, CycleEmbeddings, DirtyFlush};
use crate::memory::pg::db::{Db, Schema};
use crate::memory::schema::ensure_memory_schema;
use crate::memory::session_search::db::HistoryMessage;
use crate::memory::session_search::ingest::{IngestSession, SessionStamp, StoredSessions};
use crate::memory::tests::support::TestPg;
use crate::memory::transcript::watcher::{TranscriptSink, TranscriptWatcher, start_transcript_watcher};
use crate::memory::transcript::{TranscriptIngest, TranscriptIo};

async fn memory_db(pg: &TestPg) -> Db {
    let db = pg.db(Schema::Memory).await;
    ensure_memory_schema(&db, 384, &json!({"model": "test"})).await.expect("schema");
    db
}

fn io() -> TranscriptIo {
    let tokens = mixdog_rt::testing::tokens();
    TranscriptIo { maintenance: tokens.maintenance_io, durability: tokens.durability_io }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

async fn stored_rows(db: &Db) -> Vec<Value> {
    let rows =
        db.query("SELECT ts, role, content, source_ref, session_id, source_turn, project_id, time_source FROM entries ORDER BY id", &[]).await.expect("rows");
    rows.iter()
        .map(|r| {
            json!({
                "ts": r.get::<_, i64>(0), "role": r.get::<_, String>(1), "content": r.get::<_, String>(2), "sourceRef": r.get::<_, String>(3),
                "sessionId": r.get::<_, Option<String>>(4), "turn": r.get::<_, Option<i32>>(5), "project": r.get::<_, Option<String>>(6),
                "timeSource": r.get::<_, Option<String>>(7),
            })
        })
        .collect()
}

fn line(value: &Value) -> String {
    value.to_string()
}

struct Config {
    section: Mutex<Value>,
    enabled: AtomicBool,
}

impl CycleConfig for Config {
    fn memory_section(&self) -> Value {
        self.section.lock().unwrap().clone()
    }
    fn cycles_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }
    fn maintenance_preset(&self) -> Option<Value> {
        Some(json!({"provider": "test", "model": "m"}))
    }
}

struct Llm {
    replies: Mutex<VecDeque<String>>,
    /// Held until the test releases it: the run stays in flight for as long as the test needs.
    gate: Option<Arc<tokio::sync::Notify>>,
    /// Signalled when a call starts.
    entered: tokio::sync::Notify,
    calls: Mutex<usize>,
    prompts: Mutex<Vec<String>>,
}

#[async_trait]
impl Cycle1Llm for Llm {
    async fn call(&self, _request: &Cycle1Request, _cancel: &CancellationToken, prompt: &str) -> Result<String, String> {
        *self.calls.lock().unwrap() += 1;
        self.prompts.lock().unwrap().push(prompt.to_owned());
        self.entered.notify_one();
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        self.replies.lock().unwrap().pop_front().ok_or_else(|| "no scripted reply".to_owned())
    }
}

#[derive(Default)]
struct Embeddings {
    roots: Mutex<Vec<i64>>,
    dirty_flushes: Mutex<usize>,
    /// How many raw flushes ran, and what the next ones answer (nothing found once empty).
    raw_flushes: Mutex<usize>,
    raw_answers: Mutex<VecDeque<(usize, usize)>>,
    /// The store whose raw rows get a vector when they are asked for, those no chunk holds as the raw claim does.
    rows: Option<Db>,
    /// How often a cycle asked for the vectors of its rows, and whether they all still wait for one afterwards.
    asked: Mutex<usize>,
    failing: bool,
}

#[async_trait]
impl CycleEmbeddings for Embeddings {
    async fn flush_dirty(&self, _cancel: &CancellationToken) -> Result<DirtyFlush, String> {
        *self.dirty_flushes.lock().unwrap() += 1;
        Ok(DirtyFlush::default())
    }
    async fn sync_root(&self, root_id: i64, _cancel: &CancellationToken) -> Result<(), String> {
        self.roots.lock().unwrap().push(root_id);
        Ok(())
    }
    async fn flush_raw(&self, _limit: usize) -> Result<(usize, usize), String> {
        *self.raw_flushes.lock().unwrap() += 1;
        Ok(self.raw_answers.lock().unwrap().pop_front().unwrap_or_default())
    }
    async fn embed_rows(&self, ids: &[i64]) -> Result<Vec<i64>, String> {
        *self.asked.lock().unwrap() += 1;
        if self.failing {
            return Ok(ids.to_vec());
        }
        if let Some(db) = &self.rows {
            let sql = "UPDATE entries SET embedding = array_fill(1::real, ARRAY[384])::halfvec WHERE id = ANY($1::bigint[]) AND chunk_root IS NULL";
            db.execute(sql, &[&ids]).await.map_err(|e| e.message())?;
        }
        Ok(Vec::new())
    }
}

fn words(n: usize) -> String {
    "alpha-bravo-charlie ".repeat(n)
}

async fn seed_session(db: &Db, session: &str, rows: usize, age_ms: i64) {
    for i in 0..rows {
        let ts = now_ms() - age_ms + i as i64;
        let role = if i % 2 == 0 { "user" } else { "assistant" };
        db.execute(
            "INSERT INTO entries(ts, role, content, source_ref, session_id, source_turn, time_source) VALUES ($1, $2, $3, $4, $5, $6, 'recorded')",
            &[&ts, &role, &words(20), &format!("transcript:{session}#{i}"), &session, &(i as i32 + 1)],
        )
        .await
        .expect("seed");
    }
}

fn scripted(replies: &[&str], gate: Option<Arc<tokio::sync::Notify>>) -> Arc<Llm> {
    Arc::new(Llm {
        replies: Mutex::new(replies.iter().map(|s| (*s).to_owned()).collect()),
        gate,
        entered: Default::default(),
        calls: Mutex::new(0),
        prompts: Mutex::default(),
    })
}

fn runner(db: &Db, replies: &[&str], gate: Option<Arc<tokio::sync::Notify>>, embeddings: Arc<Embeddings>) -> (Arc<Cycle1Runner>, Arc<Llm>) {
    runner_beside(db, replies, gate, embeddings, conversation(Vec::new()))
}

fn runner_beside(
    db: &Db,
    replies: &[&str],
    gate: Option<Arc<tokio::sync::Notify>>,
    embeddings: Arc<Embeddings>,
    conversations: Arc<Conversations>,
) -> (Arc<Cycle1Runner>, Arc<Llm>) {
    let llm = scripted(replies, gate);
    let config = Arc::new(Config { section: Mutex::new(json!({})), enabled: AtomicBool::new(true) });
    (Cycle1Runner::new(db.clone(), llm.clone(), embeddings, config, conversations, Arc::new(now_ms), Arc::new(SleepRetry)), llm)
}

/// The one stored conversation; `None` while it is in use.
struct Stored(Option<Vec<HistoryMessage>>);

#[async_trait]
impl StoredSessions for Stored {
    async fn session_ids(&self) -> crate::memory::error::Result<Vec<String>> {
        Ok(Vec::new())
    }
    async fn record_stamp(&self, _: &str) -> crate::memory::error::Result<Option<String>> {
        unreachable!("only the stamp is asked for")
    }
    async fn stamp(&self, _: &str) -> crate::memory::error::Result<SessionStamp> {
        Ok(SessionStamp::Busy)
    }
    async fn read(&self, id: &str, _: Option<u64>) -> Option<IngestSession> {
        Some(IngestSession { id: id.into(), messages: self.0.clone()?, agent_only: false, held: false })
    }
}

/// `messages` (item id, row) as their session stored them, read by a process in which nothing is marked.
fn conversation(messages: Vec<(String, Value)>) -> Arc<Conversations> {
    let messages = messages.into_iter().enumerate().map(|(at, (iid, message))| HistoryMessage { iid, ordinal: at as u64, message });
    Arc::new(Conversations::new(Some(Arc::new(Stored(Some(messages.collect())))), Arc::default()))
}

/// A scheduler over `db` that reads `clock` and waits on `timer`.
fn scheduler(
    pg: &TestPg,
    db: &Db,
    llm: Arc<Llm>,
    embeddings: Arc<Embeddings>,
    config: Arc<Config>,
    clock: &Arc<std::sync::atomic::AtomicI64>,
    timer: Arc<ManualTimer>,
) -> CycleScheduler {
    let clock = Arc::clone(clock);
    CycleScheduler::new(SchedulerDeps {
        db: db.clone(),
        llm,
        embeddings,
        config,
        conversations: conversation(Vec::new()),
        state_file: pg.dir.path().join("memory-cycle-state.json"),
        lane: mixdog_rt::testing::tokens().maintenance_io,
        now: Arc::new(move || clock.load(Ordering::SeqCst)),
        timer,
    })
}

const THREE_HOURS: i64 = 3 * 60 * 60 * 1000;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn cycle1_commits_a_chunk_and_coalesces_a_concurrent_request() {
    mixdog_rt::testing::tokens();
    mixdog_rt::uses::listen(true);
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    seed_session(&db, "sess-a", 3, THREE_HOURS).await;
    let embeddings = Arc::new(Embeddings::default());
    let gate = Arc::new(tokio::sync::Notify::new());
    let (runner, llm) = runner(&db, &["Topic|decision\nShort summary", "Topic|fact\nAnother short summary"], Some(Arc::clone(&gate)), embeddings.clone());
    let config = json!({"min_batch": 1});
    let first = tokio::spawn(Arc::clone(&runner).run_cycle1(config.clone(), Cycle1Options::default()));
    llm.entered.notified().await;
    // The second caller arrives while the first holds the gate: it leaves a request and returns.
    let second = Arc::clone(&runner).run_cycle1(config.clone(), Cycle1Options::default()).await.unwrap();
    assert!(second.skipped_in_flight, "{second:?}");
    assert!(mixdog_rt::uses::take().is_empty(), "a cycle that did nothing yet is no use");
    gate.notify_one();
    let first = first.await.unwrap().unwrap();
    assert_eq!(mixdog_rt::uses::take(), ["memory"]);
    assert_eq!((first.chunks, first.processed, first.skipped_in_flight), (1, 3, false), "{first:?}");
    let rows = db
        .query("SELECT id, chunk_root, is_root, category, summary, status, element, chunk_quality IS NOT NULL FROM entries ORDER BY ts, id", &[])
        .await
        .unwrap();
    let root: i64 = rows[0].get(0);
    for row in &rows {
        assert_eq!(row.get::<_, Option<i64>>(1), Some(root));
    }
    assert_eq!(
        (rows[0].get::<_, i16>(2), rows[0].get::<_, String>(3), rows[0].get::<_, String>(4), rows[0].get::<_, String>(6)),
        (1, "decision".into(), "Short summary".into(), "Topic".into())
    );
    assert!(rows[0].get::<_, bool>(7) && rows[1].get::<_, i16>(2) == 0);
    assert_eq!(*embeddings.roots.lock().unwrap(), vec![root]);
    assert_eq!(*llm.calls.lock().unwrap(), 1);
    let requests = db.query("SELECT value FROM meta WHERE key LIKE 'cycle_request.cycle1.%'", &[]).await.unwrap();
    assert_eq!(requests.len(), 1, "the skipped caller left one coalesced request");
    assert_eq!(requests[0].get::<_, Value>(0)["count"], json!(0), "the finished run consumed it and scheduled the retry");
    // A retry drains the request: nothing is due, so it records no run.
    let drained = Arc::clone(&runner).run_cycle1(config.clone(), Cycle1Options { coalesced_retry: true, ..Cycle1Options::default() }).await.unwrap();
    assert!(drained.coalesced_retry_noop || drained.chunks == 0, "{drained:?}");
    runner.retries().cancel_all();
}

/// A run that finds nothing due, the rows that failed still in their cooldown, is no success; the repair's run takes them
/// at once, and only what it organizes ends the row of failures.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn failed_rows_stay_a_failure_until_a_run_organizes_them() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    seed_session(&db, "sess-f", 3, THREE_HOURS).await;
    let config = Arc::new(Config { section: Mutex::new(json!({})), enabled: AtomicBool::new(true) });
    let llm = scripted(&[], None);
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(now_ms()));
    let scheduler = scheduler(&pg, &db, llm.clone(), Arc::default(), config, &clock, Arc::new(ManualTimer::default()));
    let run = json!({"min_batch": 1});
    let failed = scheduler.await_cycle1_run(run.clone(), Cycle1Options::default()).await.unwrap();
    assert_eq!((failed.chunks, failed.skipped), (0, 1), "{failed:?}");
    let idle = scheduler.await_cycle1_run(run.clone(), Cycle1Options::default()).await.unwrap();
    assert_eq!((idle.chunks, idle.skipped), (0, 0), "the failed rows are in their cooldown: {idle:?}");
    assert_eq!(scheduler.ledger().health().consecutive_failures, 1, "a run that did nothing is no success");
    llm.replies.lock().unwrap().push_back("Topic|task\nShort summary".to_owned());
    let repaired = scheduler.retry_failed_run(run).await.unwrap();
    assert_eq!((repaired.chunks, repaired.processed), (1, 3), "{repaired:?}");
    assert_eq!(scheduler.ledger().health().consecutive_failures, 0);
    scheduler.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_scheduled_slot_is_claimed_once_and_counted_as_a_request() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    let now = now_ms();
    let claim = claim_and_mark_scheduled_cycle(&db, "cycle1", 600_000.0, "sig", "scheduled", Some(60_000.0), now).await;
    assert_eq!((claim.claimed, claim.next_allowed_at), (true, now + 60_000));
    let again = claim_and_mark_scheduled_cycle(&db, "cycle1", 600_000.0, "sig", "scheduled", Some(60_000.0), now + 1000).await;
    assert!(!again.claimed);
    let later = claim_and_mark_scheduled_cycle(&db, "cycle1", 600_000.0, "sig", "scheduled", Some(60_000.0), now + 60_000).await;
    assert!(later.claimed);
    assert_eq!(consume_cycle_requests(&db, "cycle1", "sig", now).await.unwrap(), 2.0);
    assert_eq!(consume_cycle_requests(&db, "cycle1", "sig", now).await.unwrap(), 0.0);
    let spaced = claim_and_mark_scheduled_cycle(&db, "cycle1", 20.0, "other", "scheduled", None, now).await;
    assert_eq!(spaced.next_allowed_at, now + 1000, "spacing is at least a second");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn the_tick_runs_the_scheduled_cycle_and_shutdown_stops_it() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    seed_session(&db, "sess-b", 3, THREE_HOURS).await;
    let state = pg.dir.path().join("memory-cycle-state.json");
    let config = Arc::new(Config { section: Mutex::new(json!({"cycle1": {"interval": "50ms", "min_batch": 1}})), enabled: AtomicBool::new(true) });
    let llm = scripted(&["Topic|task\nShort summary"], None);
    let timer = Arc::new(ManualTimer::default());
    // The scheduler reads the injected clock, as `periodicCycleDue` reads `Date.now()` in Node: the
    // first check is due only once the cycle interval has passed since `start_cycles`.
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(now_ms()));
    let scheduler = scheduler(&pg, &db, llm.clone(), Arc::default(), config, &clock, timer.clone()).with_tick(Duration::from_millis(150));
    scheduler.start_cycles().await;
    let tick = Duration::from_millis(150);
    timer.armed_at(tick).await;
    clock.fetch_add(50, Ordering::SeqCst);
    timer.fire(tick);
    // The claimed slot's coalesced retry waits out its own delay (default 1000 ms) on the timer.
    let retry = Duration::from_millis(1000);
    timer.armed_at(retry).await;
    timer.fire(retry);
    llm.entered.notified().await;
    // The run commits and clears its in-flight slot before shutdown cancels what is left.
    while scheduler.is_cycle1_running() {
        tokio::task::yield_now().await;
    }
    scheduler.shutdown().await;
    let last = db.query_opt("SELECT value FROM meta WHERE key = 'state.cycle_last_run'", &[]).await.unwrap();
    assert!(last.is_some_and(|r| r.get::<_, Value>(0)["cycle1"].as_i64().unwrap_or(0) > 0), "the scheduled tick ran cycle1");
    assert_eq!(*llm.calls.lock().unwrap(), 1);
    let document: Value = serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    assert!(document["cycles"]["cycle1"]["last_success_at"].as_i64().unwrap() > 0);
    assert_eq!(document["running"], Value::Null);
    let before = *llm.calls.lock().unwrap();
    timer.fire(tick);
    assert_eq!(*llm.calls.lock().unwrap(), before, "no tick after shutdown");
    assert!(!scheduler.is_cycle1_running());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn the_watcher_ingests_appended_transcripts_and_stops() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    let root: PathBuf = mixdog_workspace::pathguard::canonical(&pg.dir.path().join("projects")).unwrap_or_else(|_| pg.dir.path().join("projects"));
    let project_dir = root.join("proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    let file = project_dir.join("sess-w.jsonl");
    let user = |text: &str| json!({"type": "user", "message": {"content": text}, "ts": 1_700_000_000}).to_string();
    std::fs::write(&file, format!("{}\n", user("before the watcher"))).unwrap();
    std::fs::write(project_dir.join("agent-sub.jsonl"), format!("{}\n", user("a sub-agent transcript"))).unwrap();
    let root = mixdog_workspace::pathguard::canonical(&root).unwrap();

    let ingest = TranscriptIngest::new(db.clone(), io(), Arc::new(now_ms));
    let sink = TranscriptSink::default();
    let folders = Arc::new(FolderWatcher::new(sink.change_sink()).unwrap());
    let timer = Arc::new(ManualTimer::default());
    let watcher = start_transcript_watcher(root.clone(), Arc::clone(&ingest), Arc::clone(&folders), &sink, timer.clone()).await;
    assert_eq!(stored_rows(&db).await.len(), 1, "the first sweep ingests what is already there, not a sub-agent's file");
    let started = watcher.ingests_started();

    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str(&format!("{}\n", user("while the watcher runs")));
    std::fs::write(&file, text).unwrap();
    let debounce = Duration::from_millis(500);
    timer.armed_at(debounce).await;
    timer.fire_until_ingesting(debounce, &watcher, started).await;
    watcher.stop();
    watcher.finished().await.unwrap();
    assert_eq!(stored_rows(&db).await.len(), 2, "a change event is debounced into one ingest");
    assert_eq!(folders.open_watches(), 0, "the OS watch is released");
    let armed = timer.armed_for(debounce);
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str(&format!("{}\n", user("after the watcher stopped")));
    std::fs::write(&file, text).unwrap();
    sink.change_sink().changed(
        super::super::transcript::watcher::WATCH_ID,
        vec![file.to_string_lossy().into_owned()],
        mixdog_workspace::watcher::ChangeKind::Modified,
    );
    assert_eq!(watcher.timers_waiting(), 0, "no debounce timer is armed after stop");
    assert_eq!(timer.armed_for(debounce), armed);
    assert_eq!(stored_rows(&db).await.len(), 2, "nothing is ingested after stop");
}

type Armed = (Duration, Box<dyn FnOnce() + Send>);

/// A retry timer a test fires by hand.
#[derive(Default)]
struct ManualTimer {
    armed: Mutex<Vec<Armed>>,
    signal: tokio::sync::Notify,
}

impl RetryTimer for ManualTimer {
    fn arm(&self, delay: Duration, fire: Box<dyn FnOnce() + Send>) {
        self.armed.lock().unwrap().push((delay, fire));
        self.signal.notify_waiters();
    }
}

impl ManualTimer {
    /// Resolves once a timer of `delay` is armed.
    async fn armed_at(&self, delay: Duration) {
        loop {
            let notified = self.signal.notified();
            tokio::pin!(notified);
            // Registered before the check, so an arm between the two is not missed.
            notified.as_mut().enable();
            if self.armed.lock().unwrap().iter().any(|(d, _)| *d == delay) {
                return;
            }
            notified.await;
        }
    }

    fn fire(&self, delay: Duration) {
        let due: Vec<_> = {
            let mut armed = self.armed.lock().unwrap();
            let (due, rest) = std::mem::take(&mut *armed).into_iter().partition(|(d, _)| *d == delay);
            *armed = rest;
            due
        };
        for (_, fire) in due {
            fire();
        }
    }

    /// How many timers of `delay` are armed, those of a wait that is over included.
    fn armed_for(&self, delay: Duration) -> usize {
        self.armed.lock().unwrap().iter().filter(|(d, _)| *d == delay).count()
    }

    /// Fires the debounce of one written change until its ingest holds a slot: before that, `stop` cancels it as queued work, and a second
    /// event of the same write replaces the timer that was fired.
    async fn fire_until_ingesting(&self, debounce: Duration, watcher: &TranscriptWatcher, started: usize) {
        while watcher.ingests_started() == started {
            self.fire(debounce);
            tokio::task::yield_now().await;
        }
    }
}

/// Shutdown waits for the ingestion a fired debounce timer started, and arms nothing afterwards:
/// the caller may persist offsets and close the store as soon as `finished` returns.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn shutdown_joins_the_ingestion_a_fired_timer_started() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    let root = mixdog_workspace::pathguard::canonical(&pg.dir.path().join("projects")).unwrap_or_else(|_| pg.dir.path().join("projects"));
    let project_dir = root.join("proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    let file = project_dir.join("sess-j.jsonl");
    let user = |text: &str| json!({"type": "user", "message": {"content": text}, "ts": 1_700_000_000}).to_string();
    std::fs::write(&file, format!("{}\n", user("before the watcher"))).unwrap();
    let root = mixdog_workspace::pathguard::canonical(&root).unwrap();

    let ingest = TranscriptIngest::new(db.clone(), io(), Arc::new(now_ms));
    let sink = TranscriptSink::default();
    let folders = Arc::new(FolderWatcher::new(sink.change_sink()).unwrap());
    let timer = Arc::new(ManualTimer::default());
    let watcher = start_transcript_watcher(root, Arc::clone(&ingest), Arc::clone(&folders), &sink, timer.clone()).await;
    assert_eq!(stored_rows(&db).await.len(), 1);
    let started = watcher.ingests_started();

    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str(&format!("{}\n", user("appended while the timer waits")));
    std::fs::write(&file, text).unwrap();
    let debounce = Duration::from_millis(500);
    timer.armed_at(debounce).await;
    assert_eq!(stored_rows(&db).await.len(), 1, "the debounce timer has not fired: nothing ingested yet");
    timer.fire_until_ingesting(debounce, &watcher, started).await;
    watcher.stop();
    watcher.finished().await.unwrap();
    assert_eq!(stored_rows(&db).await.len(), 2, "the ingestion in flight at stop finished before `finished` returned");
    let armed = timer.armed_for(debounce);

    // A change batch that arrives after stop arms no timer.
    sink.change_sink().changed(
        super::super::transcript::watcher::WATCH_ID,
        vec![file.to_string_lossy().into_owned()],
        mixdog_workspace::watcher::ChangeKind::Modified,
    );
    assert_eq!(watcher.timers_waiting(), 0);
    assert_eq!(timer.armed_for(debounce), armed, "no debounce timer after stop");
}

/// A session whose own ingest (a close or a recall) and whose transcript both reach memory is stored once, in either order:
/// the transcript line takes over the row the session's ingest stored, and the session's ingest skips what the transcript holds.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_session_in_both_the_session_ingest_and_the_transcript_is_stored_once() {
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sess_both.jsonl");
    let user = |text: &str| json!({"type": "user", "message": {"content": text}, "ts": 1_700_000_000});
    let messages = json!([{"role": "user", "content": "the same question", "ts": 1_700_000_000}]);
    let sessions = session_ingest(&db);
    let transcripts = TranscriptIngest::new(db.clone(), io(), Arc::new(now_ms));
    let sources = || async { stored_rows(&db).await.iter().map(|row| row["sourceRef"].as_str().unwrap().to_owned()).collect::<Vec<_>>() };

    // The session's ingest first: the transcript line takes its row over.
    sessions.ingest_session(&json!({"sessionId": "sess_both", "cwd": dir.path(), "messages": messages})).await.unwrap();
    assert!(sources().await[0].starts_with("session:"));
    std::fs::write(&file, format!("{}\n", line(&user("the same question")))).unwrap();
    assert_eq!(transcripts.ingest_transcript_file(&file, Some(dir.path())).await.unwrap(), 0);
    assert_eq!(sources().await, vec!["transcript:sess_both#1".to_owned()]);

    // The session's ingest again: the transcript holds the message, nothing is added.
    sessions.ingest_session(&json!({"sessionId": "sess_both", "cwd": dir.path(), "messages": messages})).await.unwrap();
    assert_eq!(sources().await, vec!["transcript:sess_both#1".to_owned()]);
    sessions.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn rows_too_short_for_a_note_are_their_own_recap_without_a_call() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    for (i, content) in ["ok", "  ", "yes"].iter().enumerate() {
        db.execute(
            "INSERT INTO entries(ts, role, content, source_ref, session_id, time_source) VALUES ($1, 'user', $2, $3, 'tiny', 'recorded')",
            &[&(now_ms() - THREE_HOURS + i as i64), content, &format!("transcript:tiny#{i}")],
        )
        .await
        .expect("seed");
    }
    let (runner, llm) = runner(&db, &[], None, Arc::new(Embeddings::default()));
    let done = runner.run_cycle1(json!({"min_batch": 1}), Cycle1Options::default()).await.unwrap();
    assert_eq!((done.chunks, done.processed, *llm.calls.lock().unwrap()), (1, 3, 0));
    let summary: String = db.query("SELECT summary FROM entries WHERE is_root = 1", &[]).await.unwrap()[0].get(0);
    assert_eq!(summary, "USER: ok\n\nUSER: yes");
}

/// The rows' cooldown state: how many still wait, how many are due again now, and the misses counted.
async fn waiting(db: &Db) -> (i64, i64, i64) {
    let sql = "SELECT count(*), count(*) FILTER (WHERE reviewed_at IS NULL), COALESCE(sum(error_count), 0)::bigint FROM entries WHERE chunk_root IS NULL";
    let row = &db.query(sql, &[]).await.unwrap()[0];
    (row.get(0), row.get(1), row.get(2))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_stretch_without_a_recap_stays_pending_and_is_made_by_a_later_run() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    seed_session(&db, "sess-p", 3, THREE_HOURS).await;
    let config = json!({"min_batch": 1});
    // A reply that cannot be read is asked for once more.
    let (unread, llm) = runner(&db, &["I cannot do that.", "Still no note."], None, Arc::default());
    let done = unread.run_cycle1(config.clone(), Cycle1Options::default()).await.unwrap();
    assert_eq!((done.chunks, done.skipped, *llm.calls.lock().unwrap()), (0, 1, 2));
    assert_eq!(done.invalid_chunks, ["unreadable_reply"]);
    assert_eq!(waiting(&db).await, (3, 0, 3), "the miss counts toward the cooldown");
    // A provider failure is no miss, and is not asked again.
    db.execute("UPDATE entries SET reviewed_at = NULL, error_count = 0", &[]).await.unwrap();
    let (down, llm) = runner(&db, &[], None, Arc::default());
    let done = down.run_cycle1(config.clone(), Cycle1Options::default()).await.unwrap();
    assert_eq!((done.chunks, done.skipped, *llm.calls.lock().unwrap()), (0, 1, 1));
    assert_eq!(waiting(&db).await, (3, 0, 0));
    // Once the cooldown is over the next run makes it, here at the second reply.
    db.execute("UPDATE entries SET reviewed_at = reviewed_at - 7200000", &[]).await.unwrap();
    let (later, _) = runner(&db, &["no note", "Topic|decision\nShort summary"], None, Arc::default());
    let done = later.run_cycle1(config, Cycle1Options::default()).await.unwrap();
    assert_eq!((done.chunks, done.processed), (1, 3));
    assert_eq!(waiting(&db).await.0, 0);
}

fn session_ingest(db: &Db) -> crate::memory::ingest::SessionIngest {
    let flush = Arc::new(crate::memory::ingest::embed_flush::RawEmbedFlush::new(db.clone(), None));
    crate::memory::ingest::SessionIngest::new(db.clone(), flush, None, Arc::new(now_ms), mixdog_rt::testing::tokens().durability_io)
}

async fn item_ids(db: &Db) -> Vec<Option<String>> {
    db.query("SELECT item_id FROM entries ORDER BY ts, id", &[]).await.unwrap().iter().map(|row| row.get(0)).collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_message_has_its_items_id_from_either_way_in_and_is_stored_once() {
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sess_ids.jsonl");
    let (sessions, transcripts) = (session_ingest(&db), TranscriptIngest::new(db.clone(), io(), Arc::new(now_ms)));
    let at = 1_700_000_000_000_i64;
    let entry = |kind: &str, text: &str, ts: i64, id: &str| json!({"type": kind, "message": {"content": text}, "ts": ts, "itemId": id});
    let message = |role: &str, text: &str, ts: i64, id: &str| json!({"role": role, "content": text, "ts": ts, "itemId": id});
    let ingest = async |messages: Value| {
        sessions.ingest_session(&json!({"sessionId": "sess_ids", "cwd": dir.path(), "messages": messages})).await.unwrap();
    };
    let watch = async |lines: &[Value]| {
        std::fs::write(&file, lines.iter().map(|value| format!("{}\n", line(value))).collect::<String>()).unwrap();
        transcripts.ingest_transcript_file(&file, Some(dir.path())).await.unwrap();
    };
    // The same words twice within a second are two messages, whichever way each comes first.
    let mut lines = vec![entry("user", "ok", at, "itm_1")];
    watch(&lines).await;
    ingest(json!([message("user", "ok", at, "itm_1"), message("user", "ok", at + 1000, "itm_2")])).await;
    lines.push(entry("user", "ok", at + 1000, "itm_2"));
    lines.push(entry("assistant", "done", at + 2000, "itm_3"));
    watch(&lines).await;
    ingest(json!([message("user", "ok", at + 1000, "itm_2"), message("assistant", "done", at + 2000, "itm_3")])).await;
    let ids = |names: &[Option<&str>]| names.iter().map(|name| name.map(str::to_owned)).collect::<Vec<_>>();
    assert_eq!(item_ids(&db).await, ids(&[Some("itm_1"), Some("itm_2"), Some("itm_3")]));
    // A row that has its own id stands for no other message, whatever part of the conversation is given.
    ingest(json!([message("user", "ok", at + 3000, "itm_0")])).await;
    assert_eq!(item_ids(&db).await, ids(&[Some("itm_1"), Some("itm_2"), Some("itm_3"), Some("itm_0")]));
    // Rows of 1.5.10 have no id: the message is not stored again beside them, nor given to one that only says the same near it.
    let old = |text: &str, ts: i64| json!({"type": "assistant", "message": {"content": text}, "ts": ts});
    lines.extend([old("the answer", at + 9000), old("yes", at + 10_000), old("yes", at + 11_000)]);
    watch(&lines).await;
    ingest(json!([message("assistant", "the answer", at + 5000, "itm_4"), message("assistant", "yes", at + 9500, "itm_5")])).await;
    assert_eq!(item_ids(&db).await, ids(&[Some("itm_1"), Some("itm_2"), Some("itm_3"), Some("itm_0"), None, None, None]));
    sessions.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_backlog_is_worked_off_two_hundred_rows_a_run() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    for session in ["a", "b", "c", "d"] {
        seed_session(&db, session, 100, THREE_HOURS).await;
    }
    let (runner, _) = runner(&db, &["Topic|fact\nShort summary"; 60], None, Arc::default());
    let mut runs = Vec::new();
    while waiting(&db).await.0 > 0 {
        runs.push(Arc::clone(&runner).run_cycle1(json!({"min_batch": 1}), Cycle1Options::default()).await.unwrap().processed);
    }
    assert!(runs.len() >= 2 && runs.iter().all(|rows| (1..=200).contains(rows)), "{runs:?}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_masked_row_is_recapped_as_the_conversation_words_it_and_an_old_recap_that_says_the_value_goes() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    let secret = "hunter2-longer";
    let mask = |text: &str| text.replace(secret, "[redacted]");
    let texts = [
        words(20),
        format!("log in with {secret}"),
        format!("I typed {secret} for you"),
        words(20),
        format!("so {secret} works?"),
        "the log shows [redacted] there, I quote".to_owned(),
    ];
    let mut messages = Vec::new();
    for (at, text) in texts.iter().enumerate() {
        let (role, ts) = (if at % 2 == 0 { "assistant" } else { "user" }, now_ms() - THREE_HOURS + at as i64);
        // One of the masked rows has no item's id.
        let item = (at != 2).then(|| format!("itm_{at}"));
        db.execute(
            "INSERT INTO entries(ts, role, content, source_ref, session_id, time_source, item_id) VALUES ($1, $2, $3, $4, 'marked', 'recorded', $5)",
            &[&ts, &role, text, &format!("transcript:marked#{at}"), &item],
        )
        .await
        .unwrap();
        messages.push((format!("itm_{at}"), json!({"role": role, "content": mask(text)})));
    }
    // Recapped before the value was marked, of rows that do not say it themselves.
    let sql = "INSERT INTO entries(ts, role, content, source_ref, session_id, time_source, summary, category, is_root)
               VALUES ($1, 'user', 'and then?', 'transcript:marked#9', 'marked', 'recorded', $2, 'fact', 1) RETURNING id";
    let ts = now_ms() - THREE_HOURS + 9;
    let old: i64 = db.query(sql, &[&ts, &format!("It works with {secret}.")]).await.unwrap()[0].get(0);
    db.execute("UPDATE entries SET chunk_root = id WHERE id = $1", &[&old]).await.unwrap();
    let (first, llm) = runner_beside(&db, &["Topic|fact\nShort summary"; 3], None, Arc::default(), conversation(messages.clone()));
    let done = first.run_cycle1(json!({"min_batch": 1}), Cycle1Options::default()).await.unwrap();
    assert_eq!((done.processed, done.prefiltered_row_ids.len()), (6, 0), "{done:?}");
    let prompts = llm.prompts.lock().unwrap().join("\n");
    assert!(!prompts.contains(secret), "{prompts}");
    for text in ["log in with [redacted]", "I typed [redacted] for you", "so [redacted] works?", "the log shows [redacted] there, I quote"] {
        assert!(prompts.contains(text), "{text}: {prompts}");
    }
    let says = "SELECT count(*) FROM entries WHERE strpos(content || COALESCE(summary, ''), $1) > 0";
    assert_eq!(db.query(says, &[&secret]).await.unwrap()[0].get::<_, i64>(0), 0);
    assert_eq!(waiting(&db).await, (1, 1, 0), "the row of the old recap is free again");
    let (next, _) = runner_beside(&db, &[], None, Arc::default(), conversation(messages));
    assert_eq!(next.run_cycle1(json!({"min_batch": 1}), Cycle1Options::default()).await.unwrap().processed, 1);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn the_rows_of_a_conversation_in_use_are_due_again_at_once() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    seed_session(&db, "busy", 3, THREE_HOURS).await;
    let in_use = Arc::new(Conversations::new(Some(Arc::new(Stored(None))), Arc::default()));
    let (runner, llm) = runner_beside(&db, &[], None, Arc::default(), in_use);
    let done = runner.run_cycle1(json!({"min_batch": 1}), Cycle1Options::default()).await.unwrap();
    assert_eq!((done.chunks, *llm.calls.lock().unwrap()), (0, 0));
    assert_eq!(waiting(&db).await, (3, 3, 0));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_message_too_long_for_a_request_is_told_in_parts_as_one_recap() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    let ts = now_ms() - THREE_HOURS;
    let sql = "INSERT INTO entries(ts, role, content, source_ref, session_id, time_source) VALUES ($1, 'user', $2, 'transcript:huge#1', 'huge', 'recorded')";
    db.execute(sql, &[&ts, &words(4200)]).await.unwrap();
    // The second part fails at first: nothing is stored of the first.
    let (down, _) = runner(&db, &["Topic|fact\nOne."], None, Arc::default());
    let done = down.run_cycle1(json!({"min_batch": 1}), Cycle1Options::default()).await.unwrap();
    assert_eq!((done.chunks, done.skipped, waiting(&db).await), (0, 1, (1, 0, 0)));
    db.execute("UPDATE entries SET reviewed_at = NULL", &[]).await.unwrap();
    let (runner, llm) = runner(&db, &["Topic|fact\nOne.", "Other|task\nTwo.", "Third|task\nThree."], None, Arc::default());
    let done = runner.run_cycle1(json!({"min_batch": 1}), Cycle1Options::default()).await.unwrap();
    assert_eq!((done.chunks, done.processed, *llm.calls.lock().unwrap()), (1, 1, 3));
    assert!(llm.prompts.lock().unwrap().iter().all(|prompt| prompt.len() < 60_000));
    let row = &db.query("SELECT element, summary FROM entries", &[]).await.unwrap()[0];
    assert_eq!((row.get::<_, &str>(0), row.get::<_, &str>(1)), ("Topic", "One.\nTwo.\nThree."));
}

/// The session `old` cannot be read while its log stays at the first stamp.
#[derive(Default)]
struct Unreadable {
    stamp: Mutex<u64>,
    reads: Mutex<usize>,
}

#[async_trait]
impl StoredSessions for Unreadable {
    async fn session_ids(&self) -> crate::memory::error::Result<Vec<String>> {
        Ok(Vec::new())
    }
    async fn record_stamp(&self, _: &str) -> crate::memory::error::Result<Option<String>> {
        Ok(Some(self.stamp.lock().unwrap().to_string()))
    }
    async fn read(&self, id: &str, _: Option<u64>) -> Option<IngestSession> {
        if id == "old" {
            *self.reads.lock().unwrap() += 1;
            if *self.stamp.lock().unwrap() == 0 {
                return None;
            }
        }
        Some(IngestSession { id: id.into(), messages: Vec::new(), agent_only: false, held: false })
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_conversation_that_cannot_be_read_takes_no_place_until_its_log_changes() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    seed_session(&db, "old", 3, 2 * THREE_HOURS).await;
    seed_session(&db, "next", 3, THREE_HOURS).await;
    let stored = Arc::new(Unreadable::default());
    let conversations = Arc::new(Conversations::new(Some(stored.clone()), Arc::default()));
    let (runner, _) = runner_beside(&db, &["Topic|fact\nShort summary"; 2], None, Arc::default(), conversations);
    // One session a run, the oldest.
    let run = async || Arc::clone(&runner).run_cycle1(json!({"min_batch": 1, "session_cap": 1}), Cycle1Options::default()).await.unwrap().processed;
    assert_eq!((run().await, *stored.reads.lock().unwrap()), (3, 1), "the next one has its place in the same run");
    assert_eq!((run().await, *stored.reads.lock().unwrap()), (0, 1), "it is not read again");
    assert_eq!(waiting(&db).await, (3, 3, 0));
    *stored.stamp.lock().unwrap() = 1;
    assert_eq!((run().await, *stored.reads.lock().unwrap()), (3, 2));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_value_marked_during_a_request_goes_out_with_no_further_one() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    let secret = "hunter2-longer";
    // The next part of a long message, and the second try after a reply that cannot be read.
    for (session, text, reply) in [("parts", words(4200), "Topic|fact\nOne."), ("retry", words(20), "I cannot.")] {
        let sql = "INSERT INTO entries(ts, role, content, source_ref, session_id, time_source) VALUES ($1, 'user', $2, $3, $3, 'recorded')";
        db.execute(sql, &[&(now_ms() - THREE_HOURS), &format!("{text} {secret}"), &session]).await.unwrap();
        let sensitive = Arc::new(crate::memory::sensitive::SensitiveStore::default());
        let gate = Arc::new(tokio::sync::Notify::new());
        let conversations = Arc::new(Conversations::new(None, sensitive.clone()));
        let (runner, llm) = runner_beside(&db, &[reply], Some(gate.clone()), Arc::default(), conversations);
        let running = tokio::spawn(runner.run_cycle1(json!({"min_batch": 1, "session_id": session}), Cycle1Options::default()));
        llm.entered.notified().await;
        let fill = json!({"name": "browser", "arguments": {"action": "fill", "input": {"text": secret, "sensitive": true}}});
        sensitive.remember(session, &[fill]);
        gate.notify_one();
        let done = tokio::select! {
            done = running => done.unwrap().unwrap(),
            () = llm.entered.notified() => panic!("{session}: asked again"),
        };
        assert_eq!((done.chunks, done.skipped, *llm.calls.lock().unwrap()), (0, 0, 1), "{session}");
    }
    assert_eq!(waiting(&db).await, (2, 2, 0), "the next run reads them masked");
}

mod kept;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_run_that_finds_the_advisory_lock_held_records_one_request_and_calls_no_model() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    seed_session(&db, "sess-a", 3, THREE_HOURS).await;
    let (runner, llm) = runner(&db, &["Topic|decision\nShort summary"], None, Arc::new(Embeddings::default()));
    let holder = db.client().await.unwrap();
    holder.query_one("SELECT pg_advisory_lock(hashtext('mixdog.cycle1'))", &[]).await.unwrap();
    let skipped = Arc::clone(&runner).run_cycle1(json!({"min_batch": 1}), Cycle1Options::default()).await.unwrap();
    assert!(skipped.skipped_in_flight, "{skipped:?}");
    assert_eq!(*llm.calls.lock().unwrap(), 0);
    let requests = db.query("SELECT value FROM meta WHERE key LIKE 'cycle_request.cycle1.%'", &[]).await.unwrap();
    assert_eq!(requests.len(), 1, "the skipped run left one coalesced request");
    assert_eq!(requests[0].get::<_, Value>(0)["count"], json!(1));
    let unchunked: i64 = db.query("SELECT count(*) FROM entries WHERE chunk_root IS NULL", &[]).await.unwrap()[0].get(0);
    assert_eq!(unchunked, 3, "nothing was processed");
    runner.retries().cancel_all();
    holder.query_one("SELECT pg_advisory_unlock(hashtext('mixdog.cycle1'))", &[]).await.unwrap();
}
