use super::*;
use crate::memory::embed::provider::EmbeddingProvider;
use crate::model_host::ChildExit;
use tokio::io::AsyncReadExt;

const BODY: &str = "memory::embed::host::tests::host_process_body";
const MODE: &str = "MIXDOG_TEST_EMBED_HOST";
const REPORT: &str = "MIXDOG_TEST_EMBED_REPORT";
const LIMIT: Duration = Duration::from_secs(60);

struct Scripted;
impl Metadata for Scripted {
    fn dims(&self) -> usize {
        3
    }
    fn device(&self) -> &'static str {
        "cpu"
    }
}

fn test_launch(mode: &str) -> HostLaunch {
    HostLaunch {
        program: std::env::current_exe().unwrap(),
        args: ["--exact", BODY, "--nocapture", "--test-threads=1"].map(Into::into).to_vec(),
        env: vec![(MODE.to_owned(), mode.to_owned())],
    }
}

pub(super) fn real_launch(config: &EmbedConfig) -> HostLaunch {
    let mut launch = test_launch("real");
    launch.env.extend([
        ("MIXDOG_TEST_EMBED_CACHE".into(), config.cache_dir.to_string_lossy().into_owned()),
        ("MIXDOG_TEST_EMBED_LIBRARY".into(), config.ort_library.to_string_lossy().into_owned()),
        ("MIXDOG_TEST_EMBED_MODEL".into(), config.model_id.clone()),
        ("MIXDOG_TEST_EMBED_DTYPE".into(), config.dtype.clone().unwrap_or_default()),
    ]);
    launch
}

#[tokio::test(flavor = "multi_thread")]
async fn host_process_body() {
    let Ok(mode) = std::env::var(MODE) else { return };
    crate::effort_judge::host::end_with_parent();
    if let Ok(address) = std::env::var(REPORT) {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(address).unwrap();
        // The pid, then whether this process started below normal priority, read at the first moment it can: a
        // machine-wide sweep may raise the class of a host later (see `the_host_runs_below_normal_priority`).
        let below = crate::memory::tests::fakes::below_normal(std::process::id());
        stream.write_all(&std::process::id().to_le_bytes()).unwrap();
        stream.write_all(&[u8::from(below)]).unwrap();
        // Windows can reset a killed child's connection before the parent
        // reads buffered bytes. Do not serve requests until it has the report.
        let mut ack = [0];
        stream.read_exact(&mut ack).unwrap();
        assert_eq!(ack, [1]);
    }
    let tokens = mixdog_rt::testing::tokens();
    let code = if mode == "real" {
        let get = |name| std::env::var(name).unwrap();
        let dtype = get("MIXDOG_TEST_EMBED_DTYPE");
        let config = EmbedConfig {
            cache_dir: get("MIXDOG_TEST_EMBED_CACHE").into(),
            ort_library: get("MIXDOG_TEST_EMBED_LIBRARY").into(),
            model_id: get("MIXDOG_TEST_EMBED_MODEL"),
            dtype: (!dtype.is_empty()).then_some(dtype),
            sessions: 1,
            lane: tokens.cpu_bulk,
        };
        // The production host runs outside a runtime; this harness has one.
        tokio::task::block_in_place(|| serve(config, &tokio::runtime::Handle::current(), std::io::stdin().lock(), std::io::stdout().lock()))
    } else if mode == "silent" {
        std::thread::sleep(Duration::from_secs(3600));
        0
    } else {
        serve_model(
            || {
                assert_capped_while_loading();
                Ok(Scripted)
            },
            |_, request| {
                if request.text == "crash" {
                    std::process::exit(19);
                }
                if request.text == "quit" {
                    std::process::exit(0);
                }
                if request.text == "cores" {
                    return Ok(Arc::new(vec![affinity_cores() as f32]));
                }
                if request.text == "hang" {
                    std::thread::sleep(Duration::from_secs(3600));
                }
                Ok(Arc::new(vec![request.text.len() as f32, if request.query { 1.0 } else { 0.0 }, 0.25]))
            },
            std::io::stdin().lock(),
            std::io::stdout().lock(),
        )
    };
    std::process::exit(code);
}

/// The number of cores this process may run on (Windows; elsewhere the host never caps its load).
#[cfg(windows)]
fn affinity_cores() -> u32 {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
    let (mut held, mut system) = (0usize, 0usize);
    // SAFETY: the current process's pseudo handle and two out-parameters.
    assert_ne!(unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut held, &mut system) }, 0);
    held.count_ones()
}

#[cfg(not(windows))]
fn affinity_cores() -> u32 {
    0
}
/// Run by the child as its load: a host that could use several cores has one while it loads (Node's `LOAD_AFFINITY_CORES`).
fn assert_capped_while_loading() {
    if cfg!(windows) && std::thread::available_parallelism().map_or(1, usize::from) > 1 && affinity_cores() != 1 {
        std::process::exit(41);
    }
}

struct Fixture {
    provider: Arc<EmbeddingProvider>,
    reports: Reports,
    exits: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<ChildExit>>,
    loads: Arc<std::sync::atomic::AtomicUsize>,
    _cache: tempfile::TempDir,
}

type Report = (u32, bool);

struct Reports {
    inbox: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<std::io::Result<Report>>>,
    reader: tokio::task::JoinHandle<()>,
}

impl Drop for Reports {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// Accepts each child's start report on `listener` and acknowledges it.
fn collect_reports(listener: tokio::net::TcpListener) -> Reports {
    let (send, inbox) = tokio::sync::mpsc::unbounded_channel();
    let reader = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        loop {
            let report = async {
                let (mut stream, _) = listener.accept().await?;
                let pid = stream.read_u32_le().await?;
                let below = stream.read_u8().await? == 1;
                stream.write_all(&[1]).await?;
                Ok((pid, below))
            }
            .await;
            let failed = report.is_err();
            if send.send(report).is_err() || failed {
                break;
            }
        }
    });
    Reports { inbox: tokio::sync::Mutex::new(inbox), reader }
}

async fn fixture() -> Fixture {
    fixture_with_first_limit(Limits::NODE).await
}

async fn fixture_with_first_limit(first_limit: Limits) -> Fixture {
    fixture_for(config::DEFAULT_MODEL_ID, first_limit, None).await
}

async fn fixture_for(model_id: &str, first_limit: Limits, held_load: Option<(usize, Arc<tokio::sync::Notify>)>) -> Fixture {
    let cache = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = EmbedConfig {
        model_id: model_id.to_owned(),
        cache_dir: cache.path().to_owned(),
        ort_library: "unused".into(),
        dtype: None,
        sessions: 1,
        lane: mixdog_rt::testing::tokens().cpu_bulk,
    };
    let mut launch = test_launch("scripted");
    launch.env.push((REPORT.into(), listener.local_addr().unwrap().to_string()));
    let reports = collect_reports(listener);
    let (launched, exits) = tokio::sync::mpsc::unbounded_channel();
    let loads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = loads.clone();
    let provider = Arc::new(EmbeddingProvider::installed_model_with_load(cache.path(), model_id, move || {
        let launch_index = counted.fetch_add(1, Ordering::SeqCst);
        let limits = if launch_index == 0 { first_limit } else { Limits::NODE };
        let gate = held_load.as_ref().filter(|(index, _)| *index == launch_index).map(|(_, gate)| gate.clone());
        let (config, launch) = (config.clone(), launch.clone());
        let launched = launched.clone();
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            let model = Embedder::start_within(config, launch, limits).await.map_err(|e| e.message())?;
            let _ = launched.send(model.inner.pipes.child_exit.clone());
            Ok(model)
        })
    }));
    Fixture { provider, reports, exits: tokio::sync::Mutex::new(exits), loads, _cache: cache }
}

async fn peer(f: &Fixture) -> (ChildExit, u64) {
    let (child, _, _) = peer_reporting(f).await;
    let generation = child.generation;
    (child, generation)
}

/// [`peer`], and whether the host reported that it started below normal priority.
async fn peer_reporting(f: &Fixture) -> (ChildExit, u32, bool) {
    let (pid, below) = mixdog_rt::time::timeout(LIMIT, async { f.reports.inbox.lock().await.recv().await })
        .await
        .expect("child report deadline")
        .expect("child reporter ended")
        .expect("read child report");
    let child = mixdog_rt::time::timeout(LIMIT, async { f.exits.lock().await.recv().await }).await.expect("host start deadline").expect("child exit observer");
    assert_ne!(pid, std::process::id(), "inference belongs to a child");
    assert_eq!(pid, child.pid, "report belongs to the launched child");
    (child, pid, below)
}

async fn ended(child: &mut ChildExit) -> std::process::ExitStatus {
    mixdog_rt::time::timeout(LIMIT, child.wait()).await.expect("host exits")
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_are_answered_by_the_child_and_drop_ends_it() {
    let f = fixture().await;
    assert!(!f.provider.is_ready());
    let model = f.provider.warmup().await.unwrap().unwrap();
    let (mut stream, _) = peer(&f).await;
    assert_eq!(model.embed("hello", InputType::Query).await.unwrap().as_slice(), [5.0, 1.0, 0.25]);
    let batch = model.embed_batch(&["a".into(), "xyz".into()], InputType::Document).await.unwrap();
    assert_eq!(batch[0].as_slice(), [1.0, 0.0, 0.25]);
    assert_eq!(batch[1].as_slice(), [3.0, 0.0, 0.25]);
    drop(model);
    drop(f);
    ended(&mut stream).await;
}

/// Waits until the model has begun to load.
async fn loading(f: &Fixture) {
    mixdog_rt::time::timeout(LIMIT, async {
        while f.loads.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the model begins to load");
}

/// More chunks than the pool has connections.
const CHUNKS: usize = 8;

/// Answers each call with these chunks.
struct Chunks(String);

#[async_trait::async_trait]
impl crate::memory::cycles::Cycle1Llm for Chunks {
    async fn call(
        &self,
        _request: &crate::memory::cycles::Cycle1Request,
        _cancel: &tokio_util::sync::CancellationToken,
        _prompt: &str,
    ) -> std::result::Result<String, String> {
        Ok(self.0.clone())
    }
}

/// Each committed chunk starts the embedding of its root. However long the model takes, those embeddings leave the pool to the chunks still to be
/// committed, and the flush at the end of the cycle shares their vectors instead of making them again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn cycle1_commits_every_chunk_while_the_model_is_still_loading() {
    use crate::memory::cycles::embeddings::FlushEmbeddings;
    use crate::memory::cycles::rows::{PlanOptions, resolve_cycle1_plan, row_of};
    use crate::memory::cycles::window::{WindowEnv, process_cycle1_window};

    if !crate::tool_state::onnx_runtime_supported() {
        return;
    }
    let model_id = "acme/busy-cycle";
    let gate = Arc::new(tokio::sync::Notify::new());
    let f = fixture_for(model_id, Limits::NODE, Some((0, gate.clone()))).await;
    let (_pg, db, flush, _recall) = waiting_rows(&f, model_id, 0).await;
    let mut rows = Vec::new();
    for n in 0..CHUNKS {
        let content = format!("row {n}: {}", "alpha-bravo-charlie ".repeat(20));
        let stored = db
            .query(
                "INSERT INTO entries(ts, role, content, source_ref, session_id) VALUES ($1, 'user', $2, $3, 'busy')
                 RETURNING id, ts, role, content, session_id",
                &[&(n as i64), &content, &format!("busy#{n}")],
            )
            .await
            .unwrap();
        rows.push(row_of(&stored[0]));
    }
    let cancel = tokio_util::sync::CancellationToken::new();
    // With nothing to embed yet, this only makes the vector cache's table.
    assert_eq!(flush.flush_roots(&cancel).await.unwrap().attempted, 0);
    let chunks = Chunks((1..=CHUNKS).map(|n| format!("{n}|topic {n}|fact|short {n}\n")).collect());
    let env = WindowEnv { db: db.clone(), llm: Arc::new(chunks), embeddings: Arc::new(FlushEmbeddings(flush.clone())), now: Arc::new(|| 0) };
    let plan = resolve_cycle1_plan(&serde_json::json!({}), &PlanOptions::default(), None);
    // Keeps the one host up, so every inference is counted on it.
    let demand = f.provider.document_demand();

    let window = process_cycle1_window(&env, &rows, 0, &plan, &cancel).await.unwrap();
    assert_eq!((window.committed_chunks, window.failed_row_ids), (CHUNKS as i64, vec![]), "no commit waited for the model");
    let embedded = || async { db.query("SELECT count(*) FROM entries WHERE is_root = 1 AND embedding IS NOT NULL", &[]).await.unwrap()[0].get::<_, i64>(0) };
    assert_eq!(embedded().await, 0, "the model has not answered yet");

    let flushing = {
        let (flush, cancel) = (flush.clone(), cancel.clone());
        tokio::spawn(async move { flush.flush_roots(&cancel).await })
    };
    gate.notify_one();
    let flushed = flushing.await.unwrap().unwrap();
    assert!(flushed.failed.is_empty() && !flushed.timed_out, "{flushed:?}");
    db.scope().seal();
    mixdog_rt::time::timeout(LIMIT, db.scope().idle()).await.expect("the realtime embeddings end");
    assert_eq!(embedded().await, CHUNKS as i64);
    let model = f.provider.warmup().await.unwrap().unwrap();
    assert_eq!(model.inner.next_exchange.load(Ordering::SeqCst), CHUNKS as u64, "each root's text went to the model once");
    let (mut child, _) = peer(&f).await;
    drop((model, demand));
    ended(&mut child).await;
}

/// A raw flush whose model is still loading holds no connection and no row, and a second flush over the same rows takes the first one's vectors.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_raw_flush_in_the_model_holds_no_connection_or_row_and_shares_its_vectors() {
    use crate::memory::ingest::embed_flush::ClaimSeam;
    use crate::memory::pg::db::Schema;

    if !crate::tool_state::onnx_runtime_supported() {
        return;
    }
    let model_id = "acme/raw-flush";
    let gate = Arc::new(tokio::sync::Notify::new());
    let f = fixture_for(model_id, Limits::NODE, Some((0, gate.clone()))).await;
    let (pg, db, flush, _recall) = waiting_rows(&f, model_id, 3).await;
    let demand = f.provider.document_demand();
    let start = || {
        let flush = flush.clone();
        tokio::spawn(async move { flush.flush(200, None).await })
    };
    let first = start();
    loading(&f).await;
    assert_eq!(db.checked_out(), 0, "no connection waits for the model");
    let (entered, mut claimed) = tokio::sync::mpsc::unbounded_channel();
    flush.hold_after_claim(ClaimSeam { entered, release: Arc::new(tokio::sync::Semaphore::new(1)) });
    let second = start();
    mixdog_rt::time::timeout(LIMIT, claimed.recv()).await.expect("the second flush claims").expect("claimed");
    let free = pg.db(Schema::Memory).await.query("SELECT id FROM entries FOR UPDATE NOWAIT", &[]).await;
    assert_eq!(free.expect("no row waits for the model").len(), 3);

    gate.notify_one();
    let (first, second) = (first.await.unwrap(), second.await.unwrap());
    assert_eq!((first.attempted, second.attempted, first.embedded + second.embedded), (3, 3, 3), "each row was written once");
    let model = f.provider.warmup().await.unwrap().unwrap();
    assert_eq!(model.inner.next_exchange.load(Ordering::SeqCst), 3, "each text went to the model once");
    let (mut child, _) = peer(&f).await;
    drop((model, demand));
    ended(&mut child).await;
}

/// A database of `model_id` holding `rows` raw rows without a vector, with its flusher and the recall over both.
async fn waiting_rows(
    f: &Fixture,
    model_id: &str,
    rows: i32,
) -> (
    crate::memory::tests::support::TestPg,
    crate::memory::pg::db::Db,
    Arc<crate::memory::ingest::embed_flush::RawEmbedFlush>,
    crate::memory::recall::readiness::RecallEmbedder,
) {
    let pg = crate::memory::tests::support::TestPg::start().await;
    let db = pg.db(crate::memory::pg::db::Schema::Memory).await;
    crate::memory::schema::ensure_memory_schema_with_dims(&db, None, &config::identity(None, model_id, None)).await.unwrap();
    db.execute(
        "INSERT INTO entries(id, ts, role, content, source_ref, session_id)
         SELECT n, n, 'user', 'an actual record ' || n, 'raw-' || n, 'session' FROM generate_series(1, $1::int) AS n",
        &[&rows],
    )
    .await
    .unwrap();
    let flush = Arc::new(crate::memory::ingest::embed_flush::RawEmbedFlush::new(db.clone(), Some(f.provider.clone())));
    let recall = crate::memory::recall::readiness::RecallEmbedder::new(f.provider.clone(), false).with_schema(db.clone()).with_rows(flush.clone());
    (pg, db, flush, recall)
}

async fn rows_with_a_vector(db: &crate::memory::pg::db::Db) -> Vec<i64> {
    db.query("SELECT id FROM entries WHERE embedding IS NOT NULL ORDER BY id", &[]).await.unwrap().iter().map(|row| row.get(0)).collect()
}

/// Waits until no work of `db`'s scope runs.
async fn quiet(db: &crate::memory::pg::db::Db) {
    mixdog_rt::time::timeout(LIMIT, async {
        while db.scope().running() > 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the work ends");
}

/// However long the waiting rows take, a search is answered without them: its host embeds them behind it, in one flush for the searches that come
/// meanwhile.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_search_is_answered_before_the_rows_its_host_embeds_behind_it() {
    if !crate::tool_state::onnx_runtime_supported() {
        return;
    }
    let model_id = "acme/search-rows";
    let f = fixture_for(model_id, Limits::NODE, None).await;
    let (_pg, db, flush, recall) = waiting_rows(&f, model_id, 3).await;
    let (entered, mut claimed) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    flush.hold_after_claim(crate::memory::ingest::embed_flush::ClaimSeam { entered, release: release.clone() });
    let cancel = tokio_util::sync::CancellationToken::new();
    for query in ["hello", "another wording"] {
        let answer = mixdog_rt::time::timeout(LIMIT, recall.query_vector_with_wait(query, &cancel, LIMIT * 60)).await;
        assert_eq!(answer.expect("no search waits for the rows").unwrap().unwrap(), [query.len() as f32, 1.0, 0.25]);
    }
    mixdog_rt::time::timeout(LIMIT, claimed.recv()).await.expect("the rows follow the search").expect("claimed");
    assert!(rows_with_a_vector(&db).await.is_empty());
    release.add_permits(1);
    quiet(&db).await;
    assert_eq!(rows_with_a_vector(&db).await, [1, 2, 3]);
    assert_eq!(flush.calls.lock().unwrap().len(), 1);
    assert_eq!(f.loads.load(Ordering::SeqCst), 1, "the rows and both searches shared a host");
    let (mut child, _) = peer(&f).await;
    ended(&mut child).await;
}

/// The third of eight rows never comes back from the model: a stop waits neither for it nor for the rows after it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_stop_ends_a_flush_at_the_row_in_the_model() {
    if !crate::tool_state::onnx_runtime_supported() {
        return;
    }
    let model_id = "acme/stopped-row";
    let f = fixture_for(model_id, Limits::NODE, None).await;
    let (_pg, db, flush, _recall) = waiting_rows(&f, model_id, 8).await;
    db.execute("UPDATE entries SET content = 'hang' WHERE id = 6", &[]).await.unwrap();
    let host = f.provider.document_demand();
    let model = f.provider.warmup().await.unwrap().unwrap();
    flush.embed_waiting(host);
    mixdog_rt::time::timeout(LIMIT, async {
        while rows_with_a_vector(&db).await != [7, 8] {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the newest rows are embedded");
    db.scope().seal();
    mixdog_rt::time::timeout(LIMIT, db.scope().idle()).await.expect("the flush ends");
    assert_eq!(rows_with_a_vector(&db).await, [7, 8]);
    model.inner.pipes.kill.cancel();
}

/// A stop waits neither for a model that is still loading nor for the backoff of a host that a text ended.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_stop_ends_a_flush_that_waits_for_a_host() {
    if !crate::tool_state::onnx_runtime_supported() {
        return;
    }
    let model_id = "acme/stopped-host";
    let f = fixture_for(model_id, Limits::NODE, Some((0, Arc::default()))).await;
    let (_pg, db, flush, _recall) = waiting_rows(&f, model_id, 3).await;
    flush.embed_waiting(f.provider.document_demand());
    loading(&f).await;
    db.scope().seal();
    mixdog_rt::time::timeout(LIMIT, db.scope().idle()).await.expect("the flush ends while the model still loads");

    let f = fixture_for(model_id, Limits::NODE, None).await;
    let (_pg, db, flush, _recall) = waiting_rows(&f, model_id, 3).await;
    db.execute("UPDATE entries SET content = 'crash' WHERE id = 3", &[]).await.unwrap();
    let host = f.provider.document_demand();
    f.provider.warmup().await.unwrap().unwrap();
    f.provider.set_restart_count(5);
    flush.embed_waiting(host);
    let (mut child, _) = peer(&f).await;
    ended(&mut child).await;
    db.scope().seal();
    mixdog_rt::time::timeout(LIMIT, db.scope().idle()).await.expect("the flush ends");
    assert_eq!(f.loads.load(Ordering::SeqCst), 1, "it ended in the backoff");
}

/// Two flushes at once, as the scheduler's and a cycle's: the text that ends the host in one of them takes no row of the other with it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_text_that_ends_the_host_costs_another_flush_no_vector() {
    if !crate::tool_state::onnx_runtime_supported() {
        return;
    }
    let model_id = "acme/two-flushes";
    let f = fixture_for(model_id, Limits::NODE, None).await;
    let (_pg, db, flush, _recall) = waiting_rows(&f, model_id, 2).await;
    db.execute("UPDATE entries SET content = 'crash' WHERE id = 2", &[]).await.unwrap();
    let _host = f.provider.document_demand();
    let model = f.provider.warmup().await.unwrap().unwrap();
    // The crash is then the second end in a row, whose backoff outlasts the launch.
    f.provider.set_restart_count(1);
    let (entered, mut claimed) = tokio::sync::mpsc::unbounded_channel();
    flush.hold_after_claim(crate::memory::ingest::embed_flush::ClaimSeam { entered, release: Arc::new(tokio::sync::Semaphore::new(2)) });
    let mut start = async |id: i64| {
        let flush = flush.clone();
        let flushing = tokio::spawn(async move { flush.flush(1, Some(&[id])).await });
        mixdog_rt::time::timeout(LIMIT, claimed.recv()).await.expect("the flush claims").expect("claimed");
        flushing
    };
    let held = model.inner.exchange.clone().try_acquire_owned().expect("no exchange runs");
    let bad = start(2).await;
    // The cell, this test and the text with the model.
    holders(&model, 3).await;
    let good = start(1).await;
    drop(held);
    assert_eq!((bad.await.unwrap().embedded, good.await.unwrap().embedded), (0, 1));
    assert_eq!(rows_with_a_vector(&db).await, [1]);
}

/// The newest row's text ends the host each time it is tried: every other row gets its vector in the same flush, from one new host. With no host to be
/// had, a flush ends at its first claim.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_text_the_model_fails_at_costs_only_its_own_row() {
    if !crate::tool_state::onnx_runtime_supported() {
        return;
    }
    let model_id = "acme/bad-text";
    let f = fixture_for(model_id, Limits::NODE, None).await;
    let (_pg, db, flush, _recall) = waiting_rows(&f, model_id, 12).await;
    db.execute("UPDATE entries SET content = 'crash' WHERE id = 12", &[]).await.unwrap();
    let demand = f.provider.document_demand();
    f.provider.warmup().await.unwrap().unwrap();
    // The backoff the crash begins counts from the launch: here it is over at once.
    f.provider.backdate_launch(Duration::from_secs(60));
    let done = flush.flush(200, None).await;
    assert_eq!((done.attempted, done.embedded), (12, 11), "the failed row shows in the outcome");
    assert_eq!(rows_with_a_vector(&db).await, (1..=11).collect::<Vec<i64>>());
    assert_eq!(f.loads.load(Ordering::SeqCst), 2);
    drop(demand);
    for _ in 0..2 {
        let (mut child, _) = peer(&f).await;
        ended(&mut child).await;
    }

    db.execute(
        "INSERT INTO entries(id, ts, role, content, source_ref, session_id)
         SELECT n, n, 'user', 'a later record ' || n, 'raw-' || n, 'session' FROM generate_series(13, 32) AS n",
        &[],
    )
    .await
    .unwrap();
    f.provider.set_restart_count(1);
    f.provider.hold_launch_in_backoff();
    let done = flush.flush(200, None).await;
    assert_eq!((done.attempted, done.embedded), (8, 0), "the backlog is not run through without a model");
    assert_eq!(f.loads.load(Ordering::SeqCst), 2);
}

/// A text the model fails at twice is refused also where it is the last row of its flush, or the only one: no cycle waits for its vector any longer.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_text_the_model_fails_at_twice_is_refused_as_the_last_and_as_the_only_row() {
    if !crate::tool_state::onnx_runtime_supported() {
        return;
    }
    let model_id = "acme/last-text";
    let f = fixture_for(model_id, Limits::NODE, None).await;
    let (_pg, db, flush, _recall) = waiting_rows(&f, model_id, 4).await;
    db.execute("UPDATE entries SET content = 'crash' WHERE id IN (1, 4)", &[]).await.unwrap();
    let _host = f.provider.document_demand();
    for (ids, waiting) in [(vec![1, 2, 3], vec![1]), (vec![4], vec![4]), (vec![1, 2, 3], vec![]), (vec![4], vec![])] {
        // The backoff grows with each crash and counts from the launch: here it is a first one's, over at once.
        f.provider.set_restart_count(0);
        f.provider.warmup().await.unwrap().unwrap();
        f.provider.backdate_launch(Duration::from_secs(60));
        assert_eq!(flush.embed_rows(&ids).await.unwrap(), waiting, "{ids:?}");
    }
    assert_eq!(rows_with_a_vector(&db).await, [2, 3]);
    // Without a model nothing is said of a text, whatever it did before.
    f.provider.set_restart_count(0);
    f.provider.hold_launch_in_backoff();
    assert_eq!(flush.embed_rows(&[1, 4]).await.unwrap(), [4, 1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_backs_off_but_a_recovered_child_retires_without_penalizing_the_next_request() {
    let f = fixture().await;
    let failure = mixdog_rt::time::timeout(LIMIT, f.provider.embed_query("crash")).await.expect("no hang").unwrap_err();
    let (mut stream, first) = peer(&f).await;
    assert!(failure.contains("host exited"), "{failure}");
    assert!(!ended(&mut stream).await.success(), "the child crashed");
    assert!(!f.provider.is_ready());
    // Put the last launch inside the backoff, independently of the child's startup time.
    f.provider.hold_launch_in_backoff();
    let refused = f.provider.embed_query("hello").await.unwrap_err();
    assert!(refused.contains("restart backoff"), "{refused}");
    f.provider.backdate_launch(Duration::from_secs(1));
    assert_eq!(f.provider.embed_query("hello").await.unwrap().unwrap(), [5.0, 1.0, 0.25]);
    let (mut new_stream, second) = peer(&f).await;
    assert_ne!(first, second);
    ended(&mut new_stream).await;

    f.provider.hold_launch_in_backoff();
    assert_eq!(f.provider.embed_query("unseen").await.unwrap().unwrap(), [6.0, 1.0, 0.25]);
    let (mut third_stream, third) = peer(&f).await;
    assert_ne!(second, third);
    ended(&mut third_stream).await;
}

/// A loaded host that does not answer is ended once its request limit passes instead of holding the exchange for good (the limit is shortened here), and the
/// next request starts another host.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_never_answers_is_ended_at_its_request_limit_and_the_next_request_starts_another() {
    let f = fixture_with_first_limit(Limits::new(LIMIT, Duration::from_millis(300))).await;
    let model = f.provider.warmup().await.unwrap().unwrap();
    let (mut stream, first) = peer(&f).await;
    let began = std::time::Instant::now();
    let failure = mixdog_rt::time::timeout(LIMIT, model.embed("hang", InputType::Document)).await.expect("no hang").unwrap_err();
    assert!(failure.message().contains("request timed out after 300ms"), "{failure}");
    assert!(began.elapsed() >= Duration::from_millis(300), "not before the limit");
    ended(&mut stream).await;
    assert!(!f.provider.is_ready());
    // The host's end counts toward the restart backoff.
    f.provider.hold_launch_in_backoff();
    assert!(f.provider.warmup().await.err().expect("refused during the backoff").contains("restart backoff"));
    f.provider.backdate_launch(Duration::from_secs(1));
    let next = f.provider.warmup().await.unwrap().unwrap();
    let (mut new_stream, second) = peer(&f).await;
    assert_ne!(first, second);
    assert_eq!(next.embed("hello", InputType::Query).await.unwrap().as_slice(), [5.0, 1.0, 0.25]);
    drop((model, next, f));
    ended(&mut new_stream).await;
}

/// A host that is still loading is given the cold limit, not the shorter limit of a request: with a cold limit of 600 ms and a request limit of 100 ms the silent host
/// is still waited for past 100 ms and is ended by 600 ms.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_still_loading_is_given_the_cold_limit_not_the_request_limit() {
    let cache = tempfile::tempdir().unwrap();
    let config = EmbedConfig {
        model_id: config::DEFAULT_MODEL_ID.to_owned(),
        cache_dir: cache.path().to_owned(),
        ort_library: "unused".into(),
        dtype: None,
        sessions: 1,
        lane: mixdog_rt::testing::tokens().cpu_bulk,
    };
    let began = std::time::Instant::now();
    let failure = mixdog_rt::time::timeout(
        LIMIT,
        Embedder::start_within(config, test_launch("silent"), Limits::new(Duration::from_millis(600), Duration::from_millis(100))),
    )
    .await
    .expect("no hang")
    .err()
    .expect("a silent host never loads");
    assert!(began.elapsed() >= Duration::from_millis(600), "ended at {:?} ({failure})", began.elapsed());
}

/// A late alarm of a finished exchange does nothing: the identity it was armed for is no longer the armed one, so it cannot kill the host a later exchange uses.
#[tokio::test(flavor = "multi_thread")]
async fn an_alarm_of_a_finished_exchange_cannot_kill_the_next_one() {
    let f = fixture().await;
    let model = f.provider.warmup().await.unwrap().unwrap();
    let (_stream, _) = peer(&f).await;
    model.embed("one", InputType::Document).await.unwrap();
    // The first exchange's timer callback was dispatched before its reply returned and runs now, during no exchange and then during the second.
    model.inner.expire(1);
    assert!(model.alive());
    let second = model.embed("two", InputType::Document);
    model.inner.expire(1);
    assert_eq!(second.await.unwrap().as_slice(), [3.0, 0.0, 0.25]);
    assert!(model.alive());
}

/// Waits until `count` holders share `model` (the cell, the test, and callers parked on its end): a barrier on observed state, not a sleep.
async fn holders(model: &Embedder, count: usize) {
    mixdog_rt::time::timeout(LIMIT, async {
        while Arc::strong_count(&model.inner) < count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the warmups reached the host's end");
}
