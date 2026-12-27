#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "fixture I/O")]

use std::collections::BTreeSet;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use mixdog_ai::transport::BodyStream;
use mixdog_ai::transport::Exchange;
use mixdog_ai::transport::HttpResponse;
use mixdog_ai::transport::HttpSend;
use mixdog_app_protocol::v2::stats::StatsAwaits;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::TransportFault;
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_core_base::maintenance::MaintenanceSchedule;
use mixdog_ledger::append::UsageRecord;
use mixdog_ledger::db::Connection;
use mixdog_ledger::ledger::UsageLedger;
use mixdog_ledger::reader::UsageReader;
use mixdog_ledger::refresh::Pricer;
use mixdog_ledger::refresh::UsageRefresher;
use mixdog_ledger::share;
use mixdog_ledger::share::Counted;
use mixdog_ledger::share::Spent;
use mixdog_ledger::share::Standing;
use mixdog_ledger::share::Tasks;
use mixdog_ledger::writer::UsageWriter;
use ring::signature::KeyPair;
use serde_json::Value;
use serde_json::json;

use super::catalogue;
use super::catalogue::Id;
use super::code::Code;
use super::house::AppFacts;
use super::house::Began;
use super::house::House;
use super::house::Made;
use super::house::Parts;
use super::house::Past;
use super::house::Turn;
use super::report::PlanRow;
use super::report::Setup;
use super::report::Tally;
use super::report::code_rows;
use super::report::sent;

mod code;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// 2026-03-10T12:00:00Z
const NOON: i64 = 1_773_144_000_000;

/// What the person's own names look like; none of it may leave.
const PRIVATE: &str = "kimcorp";

struct OneChunk(Option<Bytes>);

#[async_trait]
impl BodyStream for OneChunk {
    async fn next(&mut self) -> Option<Result<Bytes, TransportFault>> {
        self.0.take().map(Ok)
    }
}

/// Stands for the hash in the tag of a file.
fn hash_of(file: &str) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    hasher.write(file.as_bytes());
    hasher.finish()
}

/// The statistics server, as its README tells it.
struct Fake {
    clock: Arc<AtomicI64>,
    /// How far its clock is ahead of the PC's.
    ahead: AtomicI64,
    /// Statuses it answers with before it does its work again; 0 is its work.
    refusals: Mutex<VecDeque<u16>>,
    seen: Mutex<Vec<WireRequest>>,
    file: Mutex<Option<String>>,
    /// It gives no file.
    away: AtomicBool,
    /// Whose person leaves while a report is under way.
    leaves: Mutex<Option<Arc<House>>>,
}

impl Fake {
    fn seen(&self, method: &str) -> Vec<WireRequest> {
        self.seen.lock().unwrap().iter().filter(|request| request.method == method).cloned().collect()
    }

    fn header(request: &WireRequest, name: &str) -> Option<String> {
        request.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone())
    }
}

#[async_trait]
impl HttpSend for Fake {
    async fn send(&self, request: WireRequest, _: Exchange) -> Result<HttpResponse, ProviderError> {
        let now = self.clock.load(Ordering::Relaxed) + self.ahead.load(Ordering::Relaxed);
        let mut headers = vec![("date".to_owned(), chrono::DateTime::from_timestamp_millis(now).unwrap().to_rfc2822())];
        let issued = 1 + self.seen("POST").len();
        let refused = if request.method == "GET" { None } else { self.refusals.lock().unwrap().pop_front() };
        let (status, body) = match (refused, request.method.as_str()) {
            (Some(status), _) if status > 0 => (status, String::new()),
            (_, "POST") => (201, json!({ "ticket": format!("ticket-{issued}"), "secret": "secret" }).to_string()),
            (_, "DELETE") => (204, String::new()),
            (_, "PUT") => {
                let day = chrono::NaiveDate::parse_from_str(request.url.rsplit('/').next().unwrap(), "%Y-%m-%d").unwrap();
                if day > chrono::DateTime::from_timestamp_millis(now).unwrap().date_naive() {
                    headers.push(("retry-after".to_owned(), "3600".to_owned()));
                    (409, r#"{"error":"day-not-over"}"#.to_owned())
                } else {
                    (200, "{}".to_owned())
                }
            }
            _ if self.away.load(Ordering::Relaxed) => (503, String::new()),
            _ if Self::header(&request, "prefer").is_some() => {
                let tag = Self::header(&request, "if-none-match").unwrap();
                headers.push(("ETag".to_owned(), format!("{}.{}\"", tag.split('.').next().unwrap(), now.div_euclid(DAY))));
                (304, String::new())
            }
            _ => {
                let file = self.file.lock().unwrap().clone();
                let hash = file.as_ref().map(|file| format!("\"{}.", hash_of(file)));
                headers.extend(hash.clone().map(|hash| ("ETag".to_owned(), format!("{hash}{}\"", now.div_euclid(DAY)))));
                match file {
                    None => (404, String::new()),
                    Some(_) if Self::header(&request, "if-none-match").zip(hash).is_some_and(|(tag, hash)| tag.starts_with(&hash)) => (304, String::new()),
                    Some(file) => (200, file),
                }
            }
        };
        let leaves = if request.method == "PUT" { self.leaves.lock().unwrap().take() } else { None };
        self.seen.lock().unwrap().push(request);
        if let Some(house) = leaves {
            house.set_sharing(false).await.unwrap();
        }
        // No answer is there at once: what starts beside the request finds it under way.
        tokio::task::yield_now().await;
        Ok(HttpResponse { status, headers, body: Box::new(OneChunk(Some(Bytes::from(body)))) })
    }
}

struct NoPrices;

impl Pricer for NoPrices {
    fn revision(&self) -> String {
        String::new()
    }

    fn price(&self, _: &mixdog_ledger::repair::PriceRequest) -> mixdog_ledger::Result<mixdog_ledger::repair::Priced> {
        Err(mixdog_ledger::LedgerError::Invalid("a price"))
    }
}

struct App;

/// What is recorded of the turns of a session.
static TURNS: Mutex<Vec<(&str, Turn)>> = Mutex::new(Vec::new());
/// What is kept of the sessions from before the consent.
static PASTS: Mutex<Vec<(String, Past)>> = Mutex::new(Vec::new());
/// When the messages of the model in the one turn of that session were done; none for a part of one that broke off.
static ANSWERS: Mutex<Vec<Option<i64>>> = Mutex::new(Vec::new());
/// Whose person leaves while their earlier usage is read.
static LEAVES: Mutex<Option<Arc<House>>> = Mutex::new(None);
/// How many times the limits of a plan were read.
static PLANS_READ: AtomicUsize = AtomicUsize::new(0);

fn id(id: Option<Id>) -> Id {
    id.unwrap()
}

#[async_trait]
impl AppFacts for App {
    async fn setup(&self) -> Setup {
        Setup { extensions: BTreeSet::from([id(catalogue::extension("git"))]), connectors: BTreeSet::from([id(catalogue::connector("gmail"))]) }
    }

    async fn plans(&self, used: &[Id], known: &[PlanRow]) -> Vec<PlanRow> {
        let row = |provider: &Id| {
            let tier = catalogue::tier(*provider, "Max")?;
            let held = known.iter().find(|row| (row.provider, row.tier) == (*provider, tier)).cloned();
            Some(held.unwrap_or_else(|| {
                PLANS_READ.fetch_add(1, Ordering::Relaxed);
                PlanRow { provider: *provider, tier, week_pct: Some(58), usd_per_pct: Some(3.1) }
            }))
        };
        used.iter().filter_map(row).collect()
    }

    async fn plans_at(&self, used: &[Id], times: &[i64]) -> Vec<Vec<PlanRow>> {
        vec![if used.is_empty() { Vec::new() } else { self.plans(used, &[]).await }; times.len()]
    }

    async fn past(&self, session: &str, _: i64, made: Made) -> Option<Past> {
        let leaves = LEAVES.lock().unwrap().take();
        if let Some(house) = leaves {
            house.set_sharing(false).await.unwrap();
        }
        let mut past = PASTS.lock().unwrap().iter().find(|(of, _)| of == session).map(|(_, past)| past.clone())?;
        let answers = ANSWERS.lock().unwrap();
        if !answers.is_empty() {
            let read = |at: usize| answers[at].map(|at| (at, "anthropic-oauth".to_owned(), "claude-opus-4-5".to_owned()));
            past.others = super::host::others(&made.at, &made.routes, made.until, answers.len(), read);
        }
        Some(past)
    }

    async fn turn(&self, session: &str, _: &str) -> Option<Turn> {
        TURNS.lock().unwrap().iter().find(|(of, _)| *of == session).map(|(_, turn)| turn.clone())
    }
}

/// `data` is the core's data folder.
fn code(data: &Path) -> Code {
    let tokens = mixdog_rt::testing::tokens();
    Code::new(Arc::new(mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default())), tokens, data)
}

/// A core over the ledger at `path`.
fn core(path: &Path, http: Arc<dyn HttpSend>, address: &str, key: &str, clock: &Arc<AtomicI64>) -> (Arc<House>, Arc<UsageLedger>) {
    let tokens = mixdog_rt::testing::tokens();
    let ledger = Arc::new(UsageLedger {
        writer: UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, path).unwrap(),
        reader: UsageReader::new(path, tokens.interactive_io, tokens.maintenance_io),
        refresher: UsageRefresher::new(Arc::new(NoPrices), tokens.cpu_bulk),
    });
    let now = clock.clone();
    let parts = Parts {
        address: address.to_owned(),
        // The second of two keys signs as well as the first.
        keys: vec![URL_SAFE_NO_PAD.encode([1; 32]), key.to_owned()],
        http,
        ledger: Arc::new(ledger.clone()),
        app: Arc::new(App),
        code: code(path.parent().unwrap()),
        new_installation: crate::ownership::is_new_installation(path.parent().unwrap()),
        now: Arc::new(move || now.load(Ordering::Relaxed)),
    };
    (House::new(parts), ledger)
}

struct Rig {
    dir: tempfile::TempDir,
    server: Arc<Fake>,
    house: Arc<House>,
    ledger: Arc<UsageLedger>,
    clock: Arc<AtomicI64>,
    signer: ring::signature::Ed25519KeyPair,
}

impl Rig {
    fn new(address: &str) -> Self {
        Self::in_folder(address, tempfile::tempdir().unwrap())
    }

    fn in_folder(address: &str, dir: tempfile::TempDir) -> Self {
        let clock = Arc::new(AtomicI64::new(NOON));
        let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let server = Arc::new(Fake {
            clock: clock.clone(),
            ahead: 0.into(),
            refusals: Mutex::default(),
            seen: Mutex::default(),
            file: Mutex::default(),
            away: false.into(),
            leaves: Mutex::default(),
        });
        let key = URL_SAFE_NO_PAD.encode(signer.public_key().as_ref());
        let (house, ledger) = core(&dir.path().join("ledger.sqlite"), server.clone(), address, &key, &clock);
        Self { dir, server, house, ledger, clock, signer }
    }

    fn now(&self) -> i64 {
        self.clock.load(Ordering::Relaxed)
    }

    /// Lets `ms` pass, with a quiet moment every ten minutes.
    async fn pass(&self, ms: i64) {
        for _ in 0..ms / (10 * MINUTE) {
            self.clock.fetch_add(10 * MINUTE, Ordering::Relaxed);
            self.house.tell().await.unwrap();
            self.house.tick().await.unwrap();
        }
    }

    /// Begins to take part. The report that comes with it is another test's.
    async fn join(&self) {
        self.join_telling().await;
        self.server.seen.lock().unwrap().retain(|request| request.method != "PUT");
        self.house.tick().await.unwrap();
    }

    async fn join_telling(&self) {
        assert_eq!(self.house.set_sharing(true).await.unwrap().since, Some(self.now()));
        // What goes on behind the answer rests when it is done.
        while self.house.open_rest.load(Ordering::Relaxed) != self.now() + HOUR {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    }

    /// A task comes to its end, and the open day is looked at within the minute.
    async fn task_ends(&self) {
        mixdog_rt::uses::task_ended("turn-1", self.now(), true);
        self.minutes(1).await;
    }

    /// Lets `minutes` pass, with a look at the open day after each.
    async fn minutes(&self, minutes: i64) {
        for _ in 0..minutes {
            self.clock.fetch_add(MINUTE, Ordering::Relaxed);
            self.house.tell().await.unwrap();
        }
    }

    /// The day and the body of each report that went out, and that each has a higher revision than the one before.
    fn reports(&self) -> Vec<(String, Value)> {
        let mut last = 0;
        let read = |request: WireRequest| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let revision = body["rev"].as_u64().unwrap();
            assert!(revision > last, "{revision} after {last}");
            last = revision;
            (request.url.rsplit('/').next().unwrap().to_owned(), body)
        };
        self.server.seen("PUT").into_iter().map(read).collect()
    }

    async fn request(&self, id: &str) {
        self.record(record(id, self.now())).await;
    }

    async fn record(&self, row: UsageRecord) {
        self.ledger.writer.record_queued(row).await.unwrap();
    }

    /// The `metadata` rows whose key begins with `prefix`.
    fn stored(&self, prefix: &str) -> Vec<String> {
        let conn = Connection::open(self.dir.path().join("ledger.sqlite")).unwrap();
        let mut rows = conn.prepare("SELECT key || '=' || value FROM metadata WHERE substr(key,1,length(?1))=?1 ORDER BY key").unwrap();
        rows.query_map([prefix], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    }

    fn publish(&self, figures: &Value) -> String {
        let signed = figures.to_string();
        json!({ "v": 1, "signed": signed, "sig": STANDARD.encode(self.signer.sign(signed.as_bytes())) }).to_string()
    }
}

fn record(id: &str, ts: i64) -> UsageRecord {
    serde_json::from_value(json!({
        "id": id, "ts": ts, "day": "2026-03-10", "provider": "anthropic-oauth", "model": "claude-opus-4-5", "kind": "oauth",
        "sessionId": format!("{PRIVATE}-session"), "sourceType": "lead", "input": 900, "output": 100, "cacheRead": 5000, "cacheWrite": 0,
        "costUsd": 0.1, "costSource": "catalog", "origin": "live", "durationMs": 2000, "ttftMs": 700, "account": format!("{PRIVATE}@example.com"),
        "share": { "role": "lead", "effort": "high", "thread": "thread-1", "turn": "turn-1", "checkpoint": format!("thread-1-{id}.rs"), "request": true, "taskMs": 9000 }
    }))
    .unwrap()
}

fn counted(change: impl FnOnce(&mut Counted)) -> Counted {
    let mut row = Counted {
        role: "lead".to_owned(),
        provider: "anthropic-oauth".to_owned(),
        model: "claude-opus-4-5".to_owned(),
        effort: "high".to_owned(),
        thread: "thread-1".to_owned(),
        turn: "turn-1".to_owned(),
        checkpoint: "checkpoint-1".to_owned(),
        request: true,
        tokens: Some(1000.0),
        usd: Some(0.02),
        speed: Some((100.0, 2000.0)),
        ttft_ms: Some(700.0),
        task_ms: Some(9000.0),
        ..Counted::default()
    };
    change(&mut row);
    row
}

fn end(turn: &str, ms: f64) -> Counted {
    Counted { turn: turn.to_owned(), ended: true, task_ms: Some(ms), ..Counted::default() }
}

#[tokio::test]
async fn without_an_address_there_is_nothing_of_it() {
    // A core that is not a release's.
    let rig = Rig::new(super::SERVER);
    assert_eq!(rig.house.set_sharing(true).await.unwrap(), super::house::Standing::default());
    rig.request("a").await;
    rig.pass(2 * DAY).await;
    assert_eq!(rig.house.figures(7, false).await.unwrap(), super::house::Figures::default());
    assert_eq!(rig.house.preview().await.unwrap(), None);
    rig.house.look_in();
    assert!(rig.server.seen.lock().unwrap().is_empty());
    assert!(rig.stored("share:").is_empty());
    assert!(!mixdog_rt::uses::offered());
}

struct Files(Option<&'static str>);

#[async_trait]
impl mixdog_core::run_host::native_tools::PathExists for Files {
    async fn exists(&self, path: &Path) -> bool {
        self.0.is_some_and(|only| Path::new(only) == path)
    }
}

#[tokio::test]
async fn a_core_built_with_the_address_has_none_where_it_serves_a_checkout() {
    let root = Path::new("/mixdog");
    assert_eq!(super::server_at(super::OPEN_SERVER, root, &Files(Some("/mixdog/.git"))).await, "");
    assert_eq!(super::server_at(super::OPEN_SERVER, root, &Files(None)).await, super::OPEN_SERVER);
}

#[tokio::test]
async fn without_a_consent_only_the_published_file_is_looked_at_when_the_app_looks_for_updates() {
    let rig = Rig::new("http://stats");
    *rig.server.file.lock().unwrap() = Some(rig.publish(&json!({ "kind": "mixdog-stats", "period": 7 })));
    rig.request("a").await;
    rig.pass(2 * DAY).await;
    assert!(rig.server.seen.lock().unwrap().is_empty(), "nothing is asked by itself");
    assert_eq!(rig.house.preview().await.unwrap(), None);

    // Two at once are one.
    tokio::join!(rig.house.look(), rig.house.look());
    let stored = rig.stored("share:");
    rig.clock.fetch_add(5 * MINUTE, Ordering::Relaxed);
    rig.house.look().await;
    assert_eq!(rig.stored("share:"), stored, "an answer that changes nothing is not written");
    // What is held asks nobody.
    let figures = rig.house.figures(7, true).await.unwrap();
    assert_eq!((figures.figures.unwrap()["period"].as_i64(), figures.checked_at), (Some(7), Some(NOON + 2 * DAY)));
    rig.clock.fetch_add(DAY, Ordering::Relaxed);
    rig.house.look().await;
    assert_ne!(rig.stored("share:asked:"), stored, "another tag is");
    rig.house.look().await;

    let seen = rig.server.seen.lock().unwrap().clone();
    for request in &seen {
        assert_eq!((request.method.as_str(), request.url.as_str(), request.body.len()), ("GET", "http://stats/v1/public/7.json", 0));
        assert!(request.headers.iter().all(|(name, _)| ["if-none-match", "user-agent", "prefer"].contains(&name.as_str())), "{:?}", request.headers);
    }
    let version = mixdog_rt::app_version();
    let agents = [format!("Mixdog/{version} used"), format!("Mixdog/{version}"), format!("Mixdog/{version}"), format!("Mixdog/{version}")];
    assert_eq!(seen.iter().filter_map(|request| Fake::header(request, "user-agent")).collect::<Vec<_>>(), agents);
    // The tag goes back exactly as the last answer had it, a 304 included.
    let hash = hash_of(rig.server.file.lock().unwrap().as_ref().unwrap());
    let tag = |days: i64| Some(format!("\"{hash}.{}\"", NOON.div_euclid(DAY) + days));
    assert_eq!(seen.iter().map(|request| Fake::header(request, "if-none-match")).collect::<Vec<_>>(), [None, tag(2), tag(2), tag(3)]);
    assert!(rig.stored("share:row:").is_empty() && rig.stored("share:ctl:").is_empty());
}

#[tokio::test]
async fn until_it_has_a_tag_a_look_tells_a_new_installation_from_one_that_was_in_use() {
    for (before, word) in [(None, "new"), (Some("s1"), "used")] {
        let dir = tempfile::tempdir().unwrap();
        let session = |id: &str| {
            let folder = dir.path().join("sessions").join(id);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("log.000000"), "").unwrap();
        };
        before.into_iter().for_each(session);
        drop(crate::ownership::acquire(dir.path()).unwrap());
        // What the person does before the server is first reached.
        session("s2");

        let rig = Rig::in_folder("http://stats", dir);
        *rig.server.file.lock().unwrap() = Some(rig.publish(&json!({ "kind": "mixdog-stats", "period": 7 })));
        rig.server.away.store(true, Ordering::Relaxed);
        rig.house.look().await;
        rig.request("a").await;
        rig.clock.fetch_add(3 * DAY, Ordering::Relaxed);

        // The next start of the core.
        drop(crate::ownership::acquire(rig.dir.path()).unwrap());
        let key = URL_SAFE_NO_PAD.encode(rig.signer.public_key());
        let (house, _ledger) = core(&rig.dir.path().join("ledger.sqlite"), rig.server.clone(), "http://stats", &key, &rig.clock);
        rig.server.away.store(false, Ordering::Relaxed);
        // Another period's file says nothing of the app.
        house.figures(30, false).await.unwrap();
        house.look().await;
        house.look().await;

        let version = mixdog_rt::app_version();
        let told = Some(format!("Mixdog/{version} {word}"));
        let agents: Vec<_> = rig.server.seen("GET").iter().map(|request| Fake::header(request, "user-agent")).collect();
        assert_eq!(agents, [told.clone(), None, told, Some(format!("Mixdog/{version}"))]);
    }
}

#[tokio::test]
async fn a_file_that_is_refused_is_not_fetched_again_until_it_changes() {
    let rig = Rig::new("http://stats");
    let file = rig.publish(&json!({ "kind": "mixdog-stats", "period": 7, "share": 12 }));
    let forged = file.replace("12", "99");
    let tag = |file: &str, days: i64| Some(format!("\"{}.{}\"", hash_of(file), NOON.div_euclid(DAY) + days));
    *rig.server.file.lock().unwrap() = Some(forged.clone());
    rig.house.look().await;
    let stored = rig.stored("share:");
    rig.house.look().await;
    assert_eq!(rig.stored("share:"), stored);
    assert!(rig.stored("share:pub:").is_empty());
    let refused = rig.house.figures(7, false).await.unwrap();
    assert_eq!((refused.figures, refused.checked_at, refused.unreachable), (None, None, true));
    *rig.server.file.lock().unwrap() = Some(file.clone());
    rig.house.look_in();
    while rig.stored("share:pub:").is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }

    // Waits for the look to end.
    assert!(!rig.house.figures(7, false).await.unwrap().unreachable);

    // The figures kept stay, and nobody says that they are the newest.
    rig.clock.fetch_add(DAY, Ordering::Relaxed);
    *rig.server.file.lock().unwrap() = Some(forged.clone());
    rig.house.look().await;
    let (house, _ledger) =
        core(&rig.dir.path().join("ledger.sqlite"), rig.server.clone(), "http://stats", &URL_SAFE_NO_PAD.encode(rig.signer.public_key()), &rig.clock);
    for house in [&rig.house, &house] {
        let old = house.figures(7, false).await.unwrap();
        assert_eq!((old.figures.unwrap()["share"].as_i64(), old.checked_at, old.unreachable), (Some(12), Some(NOON), true));
    }
    *rig.server.file.lock().unwrap() = Some(file.clone());
    assert!(!rig.house.figures(7, false).await.unwrap().unreachable);
    let sent: Vec<_> = rig.server.seen("GET").iter().map(|request| Fake::header(request, "if-none-match")).collect();
    let bad = tag(&forged, 0);
    assert_eq!(sent, [None, bad.clone(), bad.clone(), bad, tag(&file, 0), tag(&file, 0), tag(&forged, 1), tag(&forged, 1), tag(&forged, 1)]);
}

#[tokio::test]
async fn new_live_requests_are_counted_once_and_name_no_session_or_account() {
    let rig = Rig::new("http://stats");
    rig.request("before").await;
    rig.join().await;
    rig.request("a").await;
    rig.request("a").await;
    rig.record(UsageRecord { origin: "import".to_owned(), ..record("imported", rig.now()) }).await;
    rig.record(UsageRecord { share: None, ..record("untagged", rig.now()) }).await;
    let rows = rig.stored("share:row:");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(!rows[0].contains(PRIVATE), "{rows:?}");
}

#[tokio::test]
async fn a_day_is_sent_once_as_it_was_shown_and_several_cores_send_it_once() {
    let rig = Rig::new("http://stats");
    let (second, _ledger) = core(&rig.dir.path().join("ledger.sqlite"), rig.server.clone(), "http://stats", "", &rig.clock);
    rig.join().await;
    assert_eq!(rig.server.seen("POST").len(), 1);
    assert_eq!(rig.house.preview().await.unwrap().unwrap().body, rig.house.preview().await.unwrap().unwrap().body);
    mixdog_rt::uses::note("office");
    rig.request("a").await;
    let open = rig.house.preview().await.unwrap().unwrap();
    assert_eq!((open.day.as_str(), open.closed), ("2026-03-10", false));

    // The PC goes off, and is on again as the day ends: nothing goes out before its last requests are in.
    rig.clock.fetch_add(12 * HOUR + 5 * MINUTE, Ordering::Relaxed);
    rig.house.tick().await.unwrap();
    assert!(rig.server.seen("PUT").is_empty());
    assert_eq!(rig.stored("share:row:").len(), 1);
    rig.pass(10 * MINUTE).await;
    let shown = rig.house.preview().await.unwrap().unwrap();
    assert_eq!((shown.day.as_str(), shown.closed), ("2026-03-10", true));
    assert_eq!(shown.body, sent(&open.body, 2));
    assert!(rig.stored("share:row:").is_empty());

    rig.request("b").await;
    for _ in 0..40 {
        rig.clock.fetch_add(10 * MINUTE, Ordering::Relaxed);
        let round = async |house: &House| {
            house.tell().await?;
            house.tick().await
        };
        let (one, two) = tokio::join!(round(&rig.house), round(&second));
        one.unwrap();
        two.unwrap();
    }
    let (sent, open): (Vec<_>, Vec<_>) = rig.server.seen("PUT").into_iter().partition(|request| request.url == "http://stats/v1/reports/2026-03-10");
    assert_eq!((sent.len(), open.len()), (1, 1));
    assert_eq!(Fake::header(&sent[0], "authorization").as_deref(), Some("Bearer ticket-1.secret"));
    assert_eq!(String::from_utf8(sent[0].body.clone()).unwrap(), shown.body);
    assert_eq!(rig.house.preview().await.unwrap().unwrap().day, "2026-03-11");
}

/// The session of [`record`] is the Lead's, with a turn begun at each of `turns`.
fn worked(turns: &[i64]) {
    let sent = Some(["anthropic-oauth", "claude-opus-4-5", "xhigh"].map(str::to_owned).into());
    let turns = turns.iter().map(|at| Began { at: *at, turn: format!("turn at {at}"), sent: sent.clone() }).collect();
    *PASTS.lock().unwrap() = vec![(format!("{PRIVATE}-session"), Past { role: "lead".to_owned(), source: "lead".to_owned(), turns, others: Vec::new() })];
}

#[tokio::test]
async fn joining_tells_the_seven_days_before_as_they_would_have_been_told() {
    let rig = Rig::new("http://stats");
    worked(&[NOON - 9 * DAY, NOON - 7 * DAY, NOON - DAY, NOON - DAY + HOUR, NOON - DAY + 4 * HOUR, NOON - HOUR]);
    for (id, at) in [("eight", -8 * DAY), ("seven", -7 * DAY), ("one", -DAY + MINUTE), ("more", -DAY + 2 * MINUTE), ("next", -DAY + 2 * HOUR), ("now", -MINUTE)]
    {
        rig.record(record(id, NOON + at)).await;
    }
    let row = |id: &str| record(id, NOON - DAY + 3 * HOUR);
    rig.record(UsageRecord {
        source_type: "native-web-search".to_owned(),
        session_id: "a search".to_owned(),
        provider: "grok-oauth".to_owned(),
        ..row("search")
    })
    .await;
    rig.record(UsageRecord { source_type: "session-title".to_owned(), ..row("a title") }).await;
    let another = record("another model", NOON - DAY + 5 * HOUR);
    rig.record(UsageRecord { provider: "openai-oauth".to_owned(), model: "gpt-5.5".to_owned(), ..another }).await;
    rig.record(UsageRecord { origin: "import".to_owned(), ..row("imported") }).await;
    rig.record(UsageRecord { status: "cancelled".to_owned(), cost_usd: Some(0.3), ..row("given up") }).await;
    assert!(rig.server.seen.lock().unwrap().is_empty(), "nothing before the consent");
    rig.join_telling().await;

    let reports = rig.reports();
    assert_eq!(reports.iter().map(|(day, _)| day.as_str()).collect::<Vec<_>>(), ["2026-03-03", "2026-03-09", "2026-03-10"]);
    let of = |requests: i64, tokens: i64, usd: f64| json!([{ "role": "lead", "provider": "anthropic", "model": "claude-opus-4-5", "effort": "xhigh", "requests": requests, "tokS": 50, "ttftMs": 700, "taskTokens": tokens, "taskUsd": usd }]);
    let plan = |provider: &str| json!({ "provider": provider, "tier": "max", "weekPct": 58, "usdPerPct": 3.1 });
    assert_eq!(reports[0].1, json!({ "rev": 1, "v": 1, "measure": 2, "models": of(1, 1000, 0.1), "plans": [plan("anthropic")], "providers": ["anthropic"] }));
    let yesterday = &reports[1].1;
    // Two tasks: two requests, and one with an attempt that was given up.
    assert_eq!((&yesterday["models"], &yesterday["providers"]), (&of(3, 2000, 0.3), &json!(["anthropic", "openai", "xai"])));
    let today = &reports[2].1;
    assert_eq!((&today["models"], today["extensions"].as_array().unwrap().len()), (&of(1, 1000, 0.1), 1));

    // It goes on with what is used from here on.
    rig.request("live").await;
    rig.pass(DAY).await;
    let reports = rig.reports();
    assert_eq!((reports.len(), reports[3].0.as_str(), requests(&reports[3].1)), (4, "2026-03-10", 2));
    assert!(!format!("{:?}", rig.stored("share:")).contains(PRIVATE));
}

#[tokio::test]
async fn a_request_for_a_title_or_a_summary_in_the_leads_name_is_not_the_leads() {
    let rig = Rig::new("http://stats");
    let before = NOON - 2 * DAY;
    let made = async |id: &str, at: i64, change: fn(&mut UsageRecord)| {
        let mut row = record(id, at);
        change(&mut row);
        rig.record(row).await;
    };
    worked(&[before]);
    *ANSWERS.lock().unwrap() = (1..=9).map(|n| Some(before + n * MINUTE + 20)).chain([None]).collect();
    for n in 1..=9 {
        made(&format!("own {n}"), before + n * MINUTE, |_| {}).await;
    }
    // On the way of the ninth message, as the turn compacted, and once it was over.
    made("title", before + 9 * MINUTE + 10, |row| row.provider = "openai-oauth".to_owned()).await;
    made("summary", before + 4 * MINUTE + 30_000, |row| row.output = 20_000.0).await;
    made("judge", before + HOUR, |row| (row.provider, row.model) = ("xai".to_owned(), "grok-4".to_owned())).await;
    made("no answer", before + 5 * MINUTE + 30_000, |row| {
        (row.status, row.input, row.output, row.cost_usd) = ("failed".to_owned(), 0.0, 0.0, Some(0.0));
    })
    .await;
    rig.join_telling().await;
    let report = &rig.reports()[0];
    let row = json!([{ "role": "lead", "provider": "anthropic", "model": "claude-opus-4-5", "effort": "xhigh", "requests": 9, "tokS": 50, "ttftMs": 700, "taskTokens": 9000, "taskUsd": 0.9 }]);
    assert_eq!((report.0.as_str(), &report.1["models"], &report.1["providers"]), ("2026-03-08", &row, &json!(["anthropic"])));

    // Whether one that broke off with a bill was the task's is not known: then what the task took is not told.
    rig.house.set_sharing(false).await.unwrap();
    rig.pass(10 * MINUTE).await;
    // Under another ticket the day is told again.
    Connection::open(rig.dir.path().join("ledger.sqlite")).unwrap().execute("DELETE FROM metadata WHERE key='share:ctl:kept'", []).unwrap();
    rig.server.seen.lock().unwrap().clear();
    made("broke off", before + 2 * HOUR, |row| row.status = "cancelled".to_owned()).await;
    rig.join_telling().await;
    let row = json!([{ "role": "lead", "provider": "anthropic", "model": "claude-opus-4-5", "effort": "xhigh", "requests": 9, "tokS": 50, "ttftMs": 700 }]);
    assert_eq!(rig.reports()[0].1["models"], row);
}

#[tokio::test]
async fn nothing_from_before_the_consent_is_counted_twice() {
    let rig = Rig::new("http://stats");
    worked(&[NOON - DAY, NOON - HOUR]);
    for (id, at) in [("a", -DAY), ("b", -DAY), ("c", -MINUTE), ("d", -MINUTE)] {
        rig.record(record(id, NOON + at)).await;
    }
    rig.house.set_sharing(true).await.unwrap();
    rig.house.set_sharing(true).await.unwrap();
    // Sent before the consent, recorded after it.
    rig.record(record("late", NOON - 1)).await;
    while rig.house.open_rest.load(Ordering::Relaxed) != rig.now() + HOUR {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    let told = |rig: &Rig| {
        let mut last = std::collections::BTreeMap::new();
        for request in rig.server.seen("PUT") {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            last.insert(request.url.rsplit('/').next().unwrap().to_owned(), requests(&body));
        }
        last.into_iter().collect::<Vec<_>>()
    };
    rig.pass(HOUR).await;
    let days = |today| vec![("2026-03-09".to_owned(), 2), ("2026-03-10".to_owned(), today)];
    assert_eq!(told(&rig), days(3));
    assert_eq!(rig.server.seen("POST").len(), 1);

    // Joining again tells the open day once more under the same ticket, with a higher revision: the server replaces what it has of it.
    rig.house.set_sharing(false).await.unwrap();
    rig.pass(10 * MINUTE).await;
    let before = rig.server.seen("PUT").len();
    // The server fails at it; another core goes on.
    rig.server.refusals.lock().unwrap().push_back(503);
    rig.house.set_sharing(true).await.unwrap();
    while rig.stored("share:ctl:retry").is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    assert_eq!(rig.server.seen("PUT").len(), before + 1);
    let (second, _ledger) = core(&rig.dir.path().join("ledger.sqlite"), rig.server.clone(), "http://stats", "", &rig.clock);
    for _ in 0..6 {
        rig.clock.fetch_add(10 * MINUTE, Ordering::Relaxed);
        second.tell().await.unwrap();
    }
    assert_eq!(told(&rig), days(3));
    let reports = rig.reports();
    assert!(reports.len() > before + 1, "each with a higher revision than the one before");
    assert_eq!(reports.iter().filter(|(day, _)| day == "2026-03-09").count(), 1, "told whole");
    assert!(rig.server.seen("PUT").iter().all(|request| Fake::header(request, "authorization").as_deref() == Some("Bearer ticket-1.secret")));
    assert_eq!(rig.server.seen("POST").len(), 1);
    assert!(rig.stored("share:out:").is_empty());
}

#[tokio::test]
async fn leaving_while_the_days_before_are_read_stops_it() {
    let rig = Rig::new("http://stats");
    worked(&[NOON - DAY, NOON - HOUR]);
    rig.record(record("a", NOON - DAY)).await;
    rig.record(record("b", NOON - MINUTE)).await;
    *LEAVES.lock().unwrap() = Some(rig.house.clone());
    rig.house.set_sharing(true).await.unwrap();
    while rig.stored("share:ctl:kept").is_empty() || !rig.stored("share:ctl:lease").is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    rig.pass(DAY).await;
    assert_eq!(rig.server.seen.lock().unwrap().len(), 1, "the ticket alone was asked for");
    assert!(rig.stored("share:row:").is_empty() && rig.stored("share:out:").is_empty() && rig.stored("share:ctl:state").is_empty());
}

fn requests(body: &Value) -> i64 {
    body["models"].as_array().unwrap().iter().map(|row| row["requests"].as_i64().unwrap()).sum()
}

#[tokio::test]
async fn joining_tells_of_the_open_day_at_once_and_of_nothing_before_it() {
    let rig = Rig::new("http://stats");
    rig.request("before").await;
    rig.minutes(1).await;
    assert!(rig.server.seen.lock().unwrap().is_empty(), "nothing without a consent");
    rig.join_telling().await;
    let reports = rig.reports();
    assert_eq!((reports.len(), reports[0].0.as_str()), (1, "2026-03-10"));
    let body = &reports[0].1;
    assert_eq!((&body["models"], &body["providers"]), (&json!([]), &json!([])));
    assert_eq!(body["extensions"], json!([{ "id": "git", "used": false }]));
    assert_eq!(body["connectors"], json!([{ "id": "gmail", "used": false }]));
    assert!(body["plans"].as_array().unwrap().iter().any(|plan| plan["provider"] == "anthropic" && plan["tier"] == "max"), "{body}");

    // The day goes by without use: there is nothing more to tell of it, nor of the next one.
    for _ in 0..200 {
        rig.minutes(10).await;
        rig.house.tick().await.unwrap();
    }
    assert_eq!(rig.reports().len(), 1);

    rig.house.set_sharing(false).await.unwrap();
    rig.request("after").await;
    rig.minutes(90).await;
    assert_eq!(rig.reports().len(), 1);
}

#[tokio::test]
async fn the_first_task_that_ends_is_told_of_at_once_and_later_ones_once_an_hour() {
    let rig = Rig::new("http://stats");
    rig.join_telling().await;
    mixdog_rt::uses::task_started("turn-1", "checkpoint-1");
    rig.request("a").await;
    rig.minutes(2).await;
    assert_eq!(rig.reports().len(), 1, "it is under way");
    rig.task_ends().await;
    let reports = rig.reports();
    assert_eq!((reports.len(), requests(&reports[1].1)), (2, 1));

    rig.request("b").await;
    rig.task_ends().await;
    rig.pass(50 * MINUTE).await;
    // As after a restart, and in a second core on the data folder.
    let other = || core(&rig.dir.path().join("ledger.sqlite"), rig.server.clone(), "http://stats", "", &rig.clock);
    let (second, _ledger) = other();
    second.tell().await.unwrap();
    assert_eq!(rig.reports().len(), 2);
    rig.clock.fetch_add(10 * MINUTE, Ordering::Relaxed);
    let ((second, _ledger), (third, _other)) = (other(), other());
    let (one, two) = tokio::join!(second.tell(), third.tell());
    one.unwrap();
    two.unwrap();
    let reports = rig.reports();
    assert_eq!((reports.len(), requests(&reports[2].1)), (3, 2));

    // A PC that does nothing writes nothing either.
    rig.pass(HOUR).await;
    let (stored, read) = (rig.stored("share:"), PLANS_READ.load(Ordering::Relaxed));
    rig.pass(3 * HOUR).await;
    other().0.tell().await.unwrap();
    assert_eq!((rig.reports().len(), PLANS_READ.load(Ordering::Relaxed)), (3, read), "nothing changed");
    assert_eq!(rig.stored("share:"), stored);
}

#[tokio::test]
async fn work_without_a_pause_is_told_of_every_hour_and_no_code_is_looked_at() {
    let rig = Rig::new("http://stats");
    let schedule = MaintenanceSchedule::new();
    schedule.register_idle_probe(Arc::new(|| Box::pin(async { false })));
    rig.house.clone().register(&schedule);
    rig.join_telling().await;
    mixdog_rt::uses::task_started("turn-1", "checkpoint-1");
    let state = || serde_json::from_str::<Value>(rig.stored("share:ctl:state")[0].split_once('=').unwrap().1).unwrap();
    let (before, read) = (state(), PLANS_READ.load(Ordering::Relaxed));
    for id in ["a", "b", "c"] {
        rig.request(id).await;
        rig.clock.fetch_add(HOUR, Ordering::Relaxed);
        assert!(schedule.run_tasks(false, rig.now()).await.busy);
    }
    assert_eq!(rig.reports().iter().map(|(_, body)| requests(body)).collect::<Vec<_>>(), [0, 1, 2, 3]);
    assert_eq!(["noted", "sealed", "measured"].map(|key| state()[key].clone()), ["noted", "sealed", "measured"].map(|key| before[key].clone()));

    assert_eq!(PLANS_READ.load(Ordering::Relaxed), read, "read for the first report");
    // The next day begins with an API key alone.
    rig.clock.fetch_add(10 * HOUR, Ordering::Relaxed);
    rig.record(UsageRecord { provider: "anthropic".to_owned(), ..record("key", rig.now()) }).await;
    rig.house.tell().await.unwrap();
    assert_eq!(rig.reports().last().unwrap().1["plans"], json!([]));
    rig.clock.fetch_add(HOUR, Ordering::Relaxed);
    rig.request("plan").await;
    rig.house.tell().await.unwrap();
    assert_eq!((rig.reports().len(), PLANS_READ.load(Ordering::Relaxed)), (6, read), "known all the same");
    rig.clock.fetch_add(10 * HOUR, Ordering::Relaxed);
    rig.request("d").await;
    rig.house.tell().await.unwrap();
    assert_eq!((rig.reports().len(), PLANS_READ.load(Ordering::Relaxed)), (7, read + 1), "a day later again");
}

#[tokio::test]
async fn who_joined_awaits_the_own_figures_for_two_minutes_whatever_the_server_does() {
    for away in [false, true] {
        let rig = Rig::new("http://stats");
        let awaits = async || rig.house.standing().await.unwrap().awaits;
        let waits = if away {
            rig.server.refusals.lock().unwrap().extend([503; 100]);
            assert_eq!(rig.house.set_sharing(true).await.unwrap().awaits, Some(StatsAwaits::Report));
            StatsAwaits::Report
        } else {
            rig.join_telling().await;
            StatsAwaits::File
        };
        rig.minutes(1).await;
        assert_eq!(awaits().await, Some(waits));
        rig.minutes(1).await;
        assert_eq!((awaits().await, rig.reports().is_empty()), (None, away));
        rig.minutes(120).await;
        assert_eq!(awaits().await, None);
    }
}

#[tokio::test]
async fn what_is_counted_while_a_report_is_under_way_or_fails_is_in_the_next() {
    let rig = Rig::new("http://stats");
    rig.join_telling().await;
    rig.request("a").await;
    rig.clock.fetch_add(HOUR, Ordering::Relaxed);
    let late = async {
        while rig.server.seen("PUT").len() < 2 {
            tokio::task::yield_now().await;
        }
        rig.request("b").await;
    };
    let (told, ()) = tokio::join!(rig.house.tell(), late);
    told.unwrap();
    assert_eq!(requests(&rig.reports()[1].1), 1);
    rig.server.refusals.lock().unwrap().push_back(503);
    rig.pass(HOUR).await;
    assert_eq!(rig.reports().len(), 3);
    rig.request("c").await;
    rig.pass(3 * HOUR).await;
    let reports = rig.reports();
    assert_eq!((reports.len(), requests(&reports[2].1), requests(&reports[3].1)), (4, 2, 3));
}

#[tokio::test]
async fn the_last_report_of_a_day_replaces_the_ones_before_only_where_it_says_more() {
    let rig = Rig::new("http://stats");
    rig.join_telling().await;
    rig.request("a").await;
    rig.task_ends().await;
    assert_eq!(rig.reports().len(), 2);
    let read = PLANS_READ.load(Ordering::Relaxed);
    rig.pass(DAY).await;
    assert_eq!((rig.reports().len(), PLANS_READ.load(Ordering::Relaxed)), (2, read), "the server had all of it");
    assert!(rig.stored("share:row:").is_empty());

    // The PC goes off before the last request is told of, and is on again days later.
    rig.request("b").await;
    rig.pass(HOUR).await;
    rig.request("c").await;
    rig.clock.fetch_add(3 * DAY, Ordering::Relaxed);
    rig.pass(7 * HOUR).await;
    let reports = rig.reports();
    assert_eq!(reports.iter().map(|(day, _)| day.as_str()).collect::<Vec<_>>(), ["2026-03-10", "2026-03-10", "2026-03-11", "2026-03-11"]);
    assert_eq!([requests(&reports[2].1), requests(&reports[3].1)], [1, 2]);
    assert_eq!(reports[3].1["plans"], json!([{ "provider": "anthropic", "tier": "max", "weekPct": 58, "usdPerPct": 3.1 }]));
}

#[tokio::test]
async fn a_round_ends_when_a_task_starts_and_is_made_up_for() {
    let rig = Rig::new("http://stats");
    rig.join_telling().await;
    // Something to note, so that the round is not over before the task starts.
    rig.request("a").await;
    rig.clock.fetch_add(HOUR, Ordering::Relaxed);
    let starts = async { mixdog_rt::uses::task_started("turn-1", "checkpoint-1") };
    let (round, ()) = tokio::join!(rig.house.tick(), starts);
    round.unwrap();
    assert!(rig.stored("share:ctl:measured").is_empty());
    mixdog_rt::uses::task_ended("turn-1", rig.now(), true);
    rig.house.tick().await.unwrap();
    assert_eq!(rig.stored("share:ctl:measured").len(), 1);
}

#[tokio::test]
async fn a_look_only_says_that_the_pc_is_on_while_the_file_held_is_new() {
    let rig = Rig::new("http://stats");
    let publish = |share: i64| *rig.server.file.lock().unwrap() = Some(rig.publish(&json!({ "kind": "mixdog-stats", "period": 7, "share": share })));
    let held = async || rig.house.figures(7, true).await.unwrap().figures.unwrap()["share"].as_i64().unwrap();
    publish(1);
    rig.house.look().await;
    publish(2);
    let stored = rig.stored("share:");
    rig.clock.fetch_add(5 * HOUR, Ordering::Relaxed);
    rig.house.look().await;
    assert_eq!((held().await, rig.stored("share:")), (1, stored));
    rig.clock.fetch_add(HOUR, Ordering::Relaxed);
    rig.house.look().await;
    assert_eq!(held().await, 2);
    // The window asks for the file with the tag of a look, which counts on alone.
    publish(3);
    rig.clock.fetch_add(5 * HOUR + 59 * MINUTE + HOUR, Ordering::Relaxed);
    rig.house.look().await;
    publish(4);
    rig.clock.fetch_add(5 * HOUR, Ordering::Relaxed);
    let before = rig.stored("share:pub:");
    rig.house.look().await;
    assert_eq!(rig.stored("share:pub:"), before);
    assert!(rig.stored("share:asked:")[0].contains(&format!(".{}", rig.now().div_euclid(DAY))), "the next day's tag is kept");
    assert_eq!(rig.house.figures(7, false).await.unwrap().figures.unwrap()["share"], 4);
    let prefers: Vec<_> = rig.server.seen("GET").iter().map(|request| Fake::header(request, "prefer").is_some()).collect();
    assert_eq!(prefers, [false, true, false, false, true, false]);
}

#[tokio::test]
async fn an_answer_settles_the_report_it_was_for_and_no_other() {
    let rig = Rig::new("http://stats");
    rig.join_telling().await;
    let today = NOON.div_euclid(DAY);
    let seen = rig
        .ledger
        .writer
        .share(move |conn| {
            let state = share::control(conn)?.state.unwrap();
            let last = state.told.as_ref().map(|told| told.revision);
            let open = share::revise(conn, &state.epoch, today, last)?.unwrap();
            let report = Some(share::Sealed { body: "{}".to_owned(), due: 0, revision: 0 });
            share::seal(conn, &state.epoch, state.sealed, today, &[(today, share::Closed { report, ..share::Closed::default() })])?;
            // The answer to the report of the open day comes after the day was closed.
            share::settled(conn, &state.epoch, today, open)?;
            let left = share::control(conn)?.reports;
            let again = share::revise(conn, &state.epoch, today, last)?;
            share::settled(conn, &state.epoch, today, left[0].1.revision)?;
            Ok((open, left[0].1.revision, again, share::control(conn)?.reports.len()))
        })
        .await
        .unwrap();
    assert_eq!(seen, (2, 3, None, 0));
}

#[tokio::test]
async fn a_ledger_of_an_earlier_build_goes_on() {
    let rig = Rig::new("http://stats");
    let day = NOON.div_euclid(DAY);
    let state = json!({ "epoch": "e", "since": NOON - DAY, "ticket": { "id": "ticket-0", "secret": "s" }, "skew": 0, "noted": NOON, "sealed": day - 1 });
    let waits = json!({ "body": r#"{"v":1}"#, "due": NOON });
    let conn = Connection::open(rig.dir.path().join("ledger.sqlite")).unwrap();
    for (key, value) in [("share:ctl:state".to_owned(), state), (format!("share:out:{:07}", day - 1), waits)] {
        conn.execute("INSERT INTO metadata VALUES (?1,?2)", [key, value.to_string()]).unwrap();
    }
    worked(&[NOON - 4 * DAY]);
    rig.record(record("before", NOON - 3 * DAY)).await;
    rig.request("a").await;
    rig.minutes(1).await;
    let sent = rig.server.seen("PUT");
    assert_eq!(sent.len(), 2);
    assert_eq!((sent[0].url.as_str(), sent[0].body.as_slice()), ("http://stats/v1/reports/2026-03-09", br#"{"v":1}"#.as_slice()));
    assert!(sent[1].url.ends_with("/2026-03-10") && requests(&serde_json::from_slice(&sent[1].body).unwrap()) == 1);
    assert!(rig.stored("share:out:").is_empty());
    assert_eq!(rig.house.standing().await.unwrap().awaits, None);

    // The server does not know its ticket any more: what was used before is told under the new one too.
    rig.request("b").await;
    rig.server.refusals.lock().unwrap().push_back(401);
    rig.minutes(61).await;
    let told = |request: &WireRequest| (request.url.rsplit('/').next().unwrap().to_owned(), requests(&serde_json::from_slice(&request.body).unwrap()));
    let anew = Some("Bearer ticket-1.secret".to_owned());
    let sent: Vec<_> = rig.server.seen("PUT").iter().filter(|request| Fake::header(request, "authorization") == anew).map(told).collect();
    assert_eq!(sent, [("2026-03-07".to_owned(), 1), ("2026-03-10".to_owned(), 2)]);
}

#[tokio::test]
async fn a_report_under_way_at_leaving_counts_as_told_and_its_failure_holds_nothing_up() {
    for answer in [0, 503] {
        let rig = Rig::new("http://stats");
        worked(&[NOON - 2 * DAY]);
        rig.record(record("before", NOON - DAY)).await;
        *rig.server.leaves.lock().unwrap() = Some(rig.house.clone());
        rig.server.refusals.lock().unwrap().extend([0, answer]);
        rig.house.set_sharing(true).await.unwrap();
        while rig.stored("share:ctl:kept").is_empty() || !rig.stored("share:ctl:lease").is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        assert!(rig.stored("share:ctl:retry").is_empty());
        rig.join_telling().await;
        assert_eq!(rig.reports().iter().map(|(day, _)| day.as_str()).collect::<Vec<_>>(), ["2026-03-09", "2026-03-10"], "{answer}");
    }
}

#[tokio::test]
async fn a_report_that_failed_before_leaving_is_told_again() {
    let rig = Rig::new("http://stats");
    worked(&[NOON - 2 * DAY]);
    rig.record(record("before", NOON - DAY)).await;
    rig.server.refusals.lock().unwrap().extend([0, 503]);
    rig.house.set_sharing(true).await.unwrap();
    while rig.stored("share:ctl:retry").is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    rig.house.set_sharing(false).await.unwrap();
    rig.pass(10 * MINUTE).await;
    rig.join_telling().await;
    assert_eq!(rig.reports().iter().map(|(day, _)| day.as_str()).collect::<Vec<_>>(), ["2026-03-09", "2026-03-09", "2026-03-10"]);
}

#[tokio::test]
async fn a_window_that_opens_has_what_is_held_at_once_and_asks_for_the_newest_each_time() {
    let rig = Rig::new("http://stats");
    let publish = |share: i64| *rig.server.file.lock().unwrap() = Some(rig.publish(&json!({ "kind": "mixdog-stats", "period": 7, "share": share })));
    let share = async |held: bool| rig.house.figures(7, held).await.unwrap().figures.map(|figures| figures["share"].as_i64().unwrap());
    assert_eq!((share(true).await, rig.server.seen("GET").len()), (None, 0));
    publish(1);
    assert_eq!(share(false).await, Some(1));
    publish(2);
    assert_eq!((share(true).await, rig.server.seen("GET").len()), (Some(1), 1));
    // However new the held one is.
    for _ in 0..2 {
        rig.clock.fetch_add(5_000, Ordering::Relaxed);
        assert_eq!(share(false).await, Some(2));
    }
    let asked = rig.server.seen("GET");
    assert_eq!(asked.len(), 3);
    assert!(asked[1..].iter().all(|request| Fake::header(request, "if-none-match").is_some()));
}

#[tokio::test]
async fn windows_that_ask_together_share_one_request() {
    let rig = Rig::new("http://stats");
    *rig.server.file.lock().unwrap() = Some(rig.publish(&json!({ "kind": "mixdog-stats", "period": 7 })));
    let ask = async || rig.house.figures(7, false).await.unwrap();
    let asked = || rig.server.seen("GET").len();
    let (one, two, three) = tokio::join!(ask(), ask(), ask());
    assert!(one.figures.is_some() && !one.unreachable);
    assert_eq!((&one, &one, asked()), (&two, &three, 1));
    rig.clock.fetch_add(1_000, Ordering::Relaxed);
    assert_eq!((ask().await, asked()), (one, 1), "right after");
    rig.clock.fetch_add(1_000, Ordering::Relaxed);
    ask().await;
    assert_eq!(asked(), 2, "later");

    rig.clock.fetch_add(5_000, Ordering::Relaxed);
    rig.server.away.store(true, Ordering::Relaxed);
    let (one, two) = tokio::join!(ask(), ask());
    assert_eq!((one.unreachable, two.unreachable, asked()), (true, true, 3));
    ask().await;
    assert_eq!(asked(), 4, "to try again asks at once");
}

#[tokio::test]
async fn a_report_is_repeated_byte_for_byte_and_a_lost_ticket_is_replaced() {
    let rig = Rig::new("http://stats");
    rig.join().await;
    rig.request("a").await;
    rig.clock.fetch_add(12 * HOUR, Ordering::Relaxed);
    rig.server.refusals.lock().unwrap().extend([503, 429, 401]);
    rig.pass(12 * HOUR).await;
    let of = |day: &str| rig.server.seen("PUT").into_iter().filter(|request| request.url.ends_with(day)).collect::<Vec<_>>();
    let sent = of("/2026-03-10");
    assert_eq!(sent.len(), 4);
    assert!(sent.iter().all(|request| request.body == sent[0].body));
    assert_eq!(rig.server.seen("POST").len(), 2);
    assert_eq!(Fake::header(&sent[3], "authorization").as_deref(), Some("Bearer ticket-2.secret"));
    assert!(rig.stored("share:out:").is_empty() && rig.stored("share:ctl:retry").is_empty());

    // What the server will never take is given up.
    rig.request("b").await;
    rig.server.refusals.lock().unwrap().push_back(410);
    let before = of("/2026-03-11").len();
    rig.pass(DAY).await;
    assert_eq!(of("/2026-03-11").len(), before + 1);
    assert!(rig.stored("share:out:").is_empty());
}

#[tokio::test]
async fn a_server_that_is_away_is_asked_ever_less() {
    let rig = Rig::new("http://stats");
    rig.join().await;
    rig.request("a").await;
    rig.server.refusals.lock().unwrap().extend([503; 1000]);
    rig.pass(3 * DAY).await;
    let tries = rig.server.seen("PUT").len();
    assert!((8..=24).contains(&tries), "{tries}");
}

#[tokio::test]
async fn leaving_sends_nothing_more_and_joining_again_goes_on_with_the_ticket() {
    let rig = Rig::new("http://stats");
    // Left by a build that had tickets deleted.
    let conn = Connection::open(rig.dir.path().join("ledger.sqlite")).unwrap();
    conn.execute("INSERT INTO metadata VALUES ('share:ctl:drop:ticket-0','secret')", []).unwrap();
    drop(conn);
    worked(&[NOON - 2 * DAY]);
    rig.record(record("before", NOON - DAY)).await;
    rig.join_telling().await;
    assert_eq!(rig.reports().iter().map(|(day, _)| day.as_str()).collect::<Vec<_>>(), ["2026-03-09", "2026-03-10"]);
    rig.request("a").await;
    rig.clock.fetch_add(12 * HOUR + 10 * MINUTE, Ordering::Relaxed);
    rig.house.tick().await.unwrap();
    rig.request("b").await;
    assert_eq!((rig.stored("share:out:").len(), rig.stored("share:row:").len()), (1, 1), "one waits, one is to come");
    let asked = rig.server.seen.lock().unwrap().len();
    assert_eq!(rig.house.set_sharing(false).await.unwrap().since, None);
    rig.request("c").await;
    assert!(rig.stored("share:row:").is_empty() && rig.stored("share:out:").is_empty() && rig.stored("share:ctl:state").is_empty());
    rig.pass(DAY).await;
    assert_eq!(rig.server.seen.lock().unwrap().len(), asked);

    // The day that was told whole is not told again; the one whose report waited, and the one of leaving, are.
    let told_since = |from: usize| {
        let told = rig.server.seen("PUT").split_off(from);
        let proofs: BTreeSet<_> = told.iter().map(|request| Fake::header(request, "authorization").unwrap()).collect();
        let days = rig.reports().split_off(from).into_iter().map(|(day, body)| (day, requests(&body))).collect::<Vec<_>>();
        (proofs.into_iter().collect::<Vec<_>>(), days)
    };
    let days = |days: &[(&str, i64)]| days.iter().map(|(day, requests)| ((*day).to_owned(), *requests)).collect::<Vec<_>>();
    rig.join_telling().await;
    let expected = days(&[("2026-03-10", 1), ("2026-03-11", 2), ("2026-03-12", 0)]);
    assert_eq!(told_since(2), (vec!["Bearer ticket-1.secret".to_owned()], expected));
    assert_eq!(rig.server.seen("POST").len(), 1);

    // The server does not know the kept ticket any more: under the new one all of it is told.
    rig.house.set_sharing(false).await.unwrap();
    rig.server.refusals.lock().unwrap().push_back(401);
    rig.house.set_sharing(true).await.unwrap();
    while rig.house.open_rest.load(Ordering::Relaxed) != rig.now() {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    assert_eq!(told_since(5).1, days(&[("2026-03-12", 0)]), "refused");
    rig.minutes(1).await;
    let expected = days(&[("2026-03-09", 1), ("2026-03-10", 1), ("2026-03-11", 2), ("2026-03-12", 0)]);
    assert_eq!(told_since(6), (vec!["Bearer ticket-2.secret".to_owned()], expected));
    assert_eq!(rig.server.seen("POST").len(), 2);
}

#[tokio::test]
async fn a_ticket_that_comes_after_leaving_is_kept_for_joining_again() {
    let rig = Rig::new("http://stats");
    let ticket = |id: &str| share::Ticket { id: id.to_owned(), secret: "secret".to_owned() };
    let (late, another) = (ticket("late"), ticket("another"));
    let seen = rig
        .ledger
        .writer
        .share(move |conn| {
            share::join(conn, "first", NOON)?;
            share::leave(conn)?;
            share::issued(conn, late, Some(NOON - 13 * HOUR), NOON)?;
            let left = share::control(conn)?.state;
            share::join(conn, "second", NOON)?;
            share::issued(conn, another, Some(NOON), NOON)?;
            Ok((left, share::control(conn)?.state.unwrap()))
        })
        .await
        .unwrap();
    assert_eq!((seen.0, seen.1.ticket, seen.1.skew), (None, Some(ticket("late")), -13 * HOUR));
}

#[tokio::test]
async fn days_are_the_servers() {
    let rig = Rig::new("http://stats");
    // This PC is half a day and more ahead: its next day begins while the server's goes on.
    rig.server.ahead.store(-13 * HOUR, Ordering::Relaxed);
    rig.join().await;
    rig.request("a").await;
    assert_eq!(rig.house.preview().await.unwrap().unwrap().day, "2026-03-09");
    rig.pass(DAY).await;
    let sent = rig.server.seen("PUT");
    assert_eq!(sent.iter().map(|request| request.url.as_str()).collect::<Vec<_>>(), ["http://stats/v1/reports/2026-03-09"]);

    // Set back by a day afterwards, the closed day is not opened again.
    rig.clock.fetch_add(-DAY, Ordering::Relaxed);
    rig.request("b").await;
    rig.pass(4 * HOUR).await;
    assert_eq!(rig.server.seen("PUT").len(), 1);
}

#[tokio::test]
async fn a_day_a_fast_clock_closed_too_early_is_sent_once() {
    let rig = Rig::new("http://stats");
    rig.join().await;
    rig.clock.fetch_add(7 * HOUR, Ordering::Relaxed);
    rig.server.ahead.store(-7 * HOUR, Ordering::Relaxed);
    rig.request("a").await;
    // Closed by this PC's clock, while the server's day goes on for hours.
    rig.clock.fetch_add(5 * HOUR + 10 * MINUTE, Ordering::Relaxed);
    rig.house.tick().await.unwrap();
    let shown = rig.house.preview().await.unwrap().unwrap();
    assert_eq!((shown.day.as_str(), shown.closed), ("2026-03-10", true));
    rig.pass(DAY).await;
    let sent = rig.server.seen("PUT");
    assert_eq!(sent.len(), 1);
    assert!(sent[0].url.ends_with("/2026-03-10") && sent[0].body == shown.body.as_bytes());
    assert!(rig.stored("share:out:").is_empty());

    rig.request("b").await;
    rig.pass(DAY + 6 * HOUR).await;
    let sent = rig.server.seen("PUT");
    assert_eq!((sent.len(), sent[1].url.as_str()), (2, "http://stats/v1/reports/2026-03-11"));
}

#[tokio::test]
async fn what_is_used_after_a_restart_is_noted_before_the_first_request() {
    let rig = Rig::new("http://stats");
    rig.join().await;
    // As in a process that has just started.
    mixdog_rt::uses::listen(false);
    let (house, _ledger) = core(&rig.dir.path().join("ledger.sqlite"), rig.server.clone(), "http://stats", "", &rig.clock);
    house.resume().await.unwrap();
    mixdog_rt::uses::note("office");
    rig.request("a").await;
    let body = rig.house.preview().await.unwrap().unwrap().body;
    assert!(body.contains(r#"{"id":"office","used":true}"#), "{body}");

    rig.house.set_sharing(false).await.unwrap();
    house.resume().await.unwrap();
    mixdog_rt::uses::note("office");
    assert!(mixdog_rt::uses::take().is_empty(), "nobody takes part");
}

#[tokio::test]
async fn only_a_task_that_came_to_its_own_end_has_a_time() {
    let rig = Rig::new("http://stats");
    rig.join().await;
    let time = async || {
        let body: Value = serde_json::from_str(&rig.house.preview().await.unwrap().unwrap().body).unwrap();
        body["models"][0].get("taskMs").and_then(Value::as_u64)
    };
    for (id, by_itself) in [("stopped", false), ("done", true)] {
        mixdog_rt::uses::task_started("turn-1", "checkpoint-1");
        rig.request(id).await;
        std::thread::sleep(std::time::Duration::from_millis(20));
        mixdog_rt::uses::task_ended("turn-1", rig.now(), by_itself);
        assert_eq!(time().await, None);
        // The end goes with the next thing that is written.
        rig.request(&format!("after {id}")).await;
        assert_eq!(time().await.is_some(), by_itself);
    }

    // The last before the core stops.
    let row = record("last", rig.now());
    let share = row.share.clone().map(|share| share::ShareTag { turn: "turn-2".to_owned(), effort: "low".to_owned(), ..share });
    mixdog_rt::uses::task_started("turn-2", "checkpoint-2");
    rig.record(UsageRecord { share, ..row }).await;
    mixdog_rt::uses::task_ended("turn-2", rig.now(), true);
    rig.ledger.writer.share(share::note_ends).await.unwrap();
    assert!(rig.stored("share:row:").iter().any(|row| row.contains("end:turn-2")));
}

#[tokio::test]
async fn new_models_are_believed_from_a_rightly_signed_file_alone() {
    let rig = Rig::new("http://stats");
    rig.join().await;
    rig.record(UsageRecord { model: "claude-99-sample".to_owned(), ..record("a", rig.now()) }).await;
    let models = async || {
        let body: Value = serde_json::from_str(&rig.house.preview().await.unwrap().unwrap().body).unwrap();
        body["models"].as_array().unwrap().iter().map(|row| row["model"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    let file =
        rig.publish(&json!({ "kind": "mixdog-stats", "period": 7, "newModels": [{ "model": "claude-98-sample", "maker": "anthropic", "day": "2026-03-09" }] }));
    *rig.server.file.lock().unwrap() = Some(file.replace("claude-98", "claude-99"));
    assert!(rig.house.figures(7, false).await.unwrap().unreachable);
    assert!(models().await.is_empty());
    let file =
        rig.publish(&json!({ "kind": "mixdog-stats", "period": 7, "newModels": [{ "model": "claude-99-sample", "maker": "anthropic", "day": "2026-03-09" }] }));
    *rig.server.file.lock().unwrap() = Some(file);
    rig.house.figures(7, false).await.unwrap();
    assert_eq!(models().await, ["claude-99-sample"]);

    catalogue::learn(["C:\\kimcorp\\plans", "kim corp", "kim@corp", "", &"a".repeat(101)].into_iter());
    assert_eq!(catalogue::model("C:\\kimcorp\\plans").or(catalogue::model("kim corp")).or(catalogue::model("kim@corp")), None);
    assert_eq!(catalogue::model("claude-99-sample"), None, "gone from the list");
}

#[test]
fn a_limit_read_long_ago_tells_nothing() {
    let history = |read_at: i64| json!({ "focus": { "readAt": read_at, "usedPct": 58.4 }, "summary": { "costPerPercent": 3.1, "estimateSamples": 20 } });
    assert_eq!(super::host::week_of(&history(NOON - 35 * HOUR), NOON as f64), (Some(58), Some(3.1)));
    assert_eq!(super::host::week_of(&history(NOON - 37 * HOUR), NOON as f64), (None, None));
}

#[tokio::test]
async fn figures_with_another_signature_are_not_shown() {
    let rig = Rig::new("http://stats");
    let file = rig.publish(&json!({ "kind": "mixdog-stats", "period": 7, "share": 12 }));
    let (key, other) = (URL_SAFE_NO_PAD.encode(rig.signer.public_key().as_ref()), URL_SAFE_NO_PAD.encode([1; 32]));
    let opens = |keys: &[&String]| super::published::open(&file, &keys.iter().map(ToString::to_string).collect::<Vec<_>>(), 7).is_some();
    assert_eq!([opens(&[&key]), opens(&[&key, &other]), opens(&[&other, &key]), opens(&[&other]), opens(&[])], [true, true, true, false, false]);
}

#[test]
fn the_apps_own_keys_can_be_read() {
    let keys: BTreeSet<_> = super::PUBLIC_KEYS.iter().map(|key| URL_SAFE_NO_PAD.decode(key).unwrap()).collect();
    assert_eq!(keys.iter().map(Vec::len).collect::<Vec<_>>(), [32, 32], "the one in use and the next");
}

#[test]
fn figures_are_medians_of_what_was_measured() {
    let mut tally = Tally::default();
    tally.add(counted(|_| {}));
    tally.add(counted(|row| (row.speed, row.ttft_ms) = (Some((300.0, 2000.0)), Some(900.0))));
    tally.add(counted(|row| (row.speed, row.ttft_ms, row.tokens, row.usd, row.failed) = (None, None, None, None, true)));
    // A request nobody measured makes its task unknown, not smaller.
    tally.add(counted(|row| (row.turn, row.tokens) = ("turn-2".to_owned(), Some(9.0))));
    tally.add(counted(|row| (row.turn, row.tokens, row.usd, row.speed, row.ttft_ms) = ("turn-2".to_owned(), None, None, Some((200.0, 1000.0)), None)));
    tally.add(end("turn-1", 9000.0));
    // One that was stopped has no time, and one that went on with another effort is neither's.
    tally.add(counted(|row| (row.auto, row.turn, row.speed, row.ttft_ms, row.tokens, row.usd) = (true, "turn-4".to_owned(), None, None, None, None)));
    tally.add(end("turn-4", 9000.0));
    let bare = |turn: &str, effort: &str| counted(|row| (row.turn, row.effort, row.speed, row.ttft_ms) = (turn.to_owned(), effort.to_owned(), None, None));
    tally.add(bare("turn-2", "high"));
    tally.add(bare("turn-3", "high"));
    tally.add(bare("turn-3", "low"));
    tally.add(end("turn-3", 5.0));
    // An attempt that was given up was paid for, but is no request.
    tally.add(counted(|row| (row.request, row.speed, row.ttft_ms) = (false, None, None)));
    let setup = Setup { extensions: BTreeSet::from([id(catalogue::extension("autoEffort"))]), ..Setup::default() };
    let report = serde_json::to_value(tally.report(Some(&setup), Vec::new(), Vec::new())).unwrap();
    assert_eq!(report["extensions"], json!([{ "id": "autoEffort", "used": true }]));
    let mut fixed = Tally::default();
    fixed.add(counted(|_| {}));
    let fixed = serde_json::to_value(fixed.report(Some(&setup), Vec::new(), Vec::new())).unwrap();
    assert_eq!(fixed["extensions"], json!([{ "id": "autoEffort", "used": false }]), "no request had it");
    assert_eq!(
        report["models"],
        json!([
            { "role": "lead", "provider": "anthropic", "model": "claude-opus-4-5", "effort": "high", "requests": 7, "tokS": 100, "ttftMs": 700, "taskTokens": 3000, "taskUsd": 0.06, "taskMs": 9000 },
            { "role": "lead", "provider": "anthropic", "model": "claude-opus-4-5", "effort": "high", "auto": true, "requests": 1, "taskMs": 9000 },
            { "role": "lead", "provider": "anthropic", "model": "claude-opus-4-5", "effort": "low", "requests": 1 }
        ])
    );
}

fn texts<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(rows) => rows.iter().for_each(|row| texts(row, out)),
        Value::Object(fields) => fields.values().for_each(|value| texts(value, out)),
        _ => {}
    }
}

/// A new field, or a word that is not one of these, must fail here: people were told what a report holds.
#[test]
fn a_report_holds_these_fields_and_only_names_of_the_app() {
    let mut tally = Tally::default();
    let own = |text: &str| format!("{PRIVATE}{text}");
    tally.add(counted(|row| row.used = ["git", "voice", "notion", "kimcorp-crm", "C:\\kimcorp\\plans"].map(str::to_owned).to_vec()));
    tally.add(counted(|row| row.role = own("-agent")));
    tally.add(counted(|row| row.model = own("-13b")));
    tally.add(counted(|row| row.effort = own(" hard")));
    tally.add(counted(|row| (row.provider, row.model, row.turn) = (own("-endpoint"), "gpt-5.5".to_owned(), own("-turn"))));
    tally.add(counted(|row| (row.provider, row.model) = ("mixdog-local".to_owned(), "C:\\models\\kimcorp.gguf".to_owned())));
    tally.add(counted(|row| {
        (row.role, row.provider, row.model, row.effort, row.turn) =
            ("reviewer".to_owned(), "openai-oauth".to_owned(), "gpt-5.5".to_owned(), String::new(), own("-other"))
    }));
    for turn in ["turn-1".to_owned(), own("-turn"), own("-other")] {
        tally.add(end(&turn, 9000.0));
    }
    let subscription = |name: &str| catalogue::provider(name);
    assert_eq!(catalogue::tier(subscription("openai-oauth"), &own(" Enterprise")), None);
    let plans = vec![PlanRow {
        provider: subscription("anthropic-oauth"),
        tier: id(catalogue::tier(subscription("anthropic-oauth"), "Max")),
        week_pct: Some(58),
        usd_per_pct: Some(3.1),
    }];
    let setup = Setup { extensions: BTreeSet::from([id(catalogue::extension("office"))]), connectors: BTreeSet::from([id(catalogue::connector("gmail"))]) };
    let file = |turn: &str, path: &str, written: u32, kept: u32| Standing { turn: turn.to_owned(), path: format!("{PRIVATE}/{path}"), written, kept };
    let spent = |role: &str| Spent {
        role: role.to_owned(),
        provider: "anthropic-oauth".to_owned(),
        model: "claude-opus-4-5".to_owned(),
        effort: "high".to_owned(),
        auto: true,
        usd: Some(1.0),
        ms: Some(8000.0),
        tokens: None,
    };
    let tasks = Tasks::from([(own("-turn"), spent("worker")), (own("-other"), spent(&own("-agent")))]);
    let code = code_rows(&[file(&own("-turn"), "a.rs", 30, 20), file(&own("-turn"), "a.kimcorp", 10, 0), file(&own("-other"), "b.py", 5, 5)], &tasks);
    let body: Value = serde_json::from_str(&tally.report(Some(&setup), plans, code).body()).unwrap();
    let run = |role: &str, provider: &str, model: &str, effort: &str| json!({ "role": role, "provider": provider, "model": model, "effort": effort, "requests": 1, "tokS": 50, "ttftMs": 700, "taskTokens": 1000, "taskUsd": 0.02, "taskMs": 9000 });
    let expected = json!({
        "v": 1,
        "measure": 2,
        "models": [run("lead", "anthropic", "claude-opus-4-5", "high"), run("lead", "api", "gpt-5.5", "high"), run("reviewer", "openai", "gpt-5.5", "none")],
        "code": [
            { "role": "worker", "provider": "anthropic", "model": "claude-opus-4-5", "effort": "high", "auto": true, "lang": "rust", "written": 30, "kept": 20, "usd": 0.75, "ms": 6000 },
            { "role": "worker", "provider": "anthropic", "model": "claude-opus-4-5", "effort": "high", "auto": true, "lang": "other", "written": 10, "kept": 0, "usd": 0.25, "ms": 2000 },
        ],
        "plans": [{ "provider": "anthropic", "tier": "max", "weekPct": 58, "usdPerPct": 3.1 }],
        "providers": ["anthropic", "api", "local", "openai"],
        "extensions": [{ "id": "git", "used": true }, { "id": "localProvider", "used": true }, { "id": "office", "used": false }, { "id": "voice", "used": true }],
        "connectors": [{ "id": "gmail", "used": false }, { "id": "notion", "used": true }],
    });
    let mut found = Vec::new();
    texts(&body, &mut found);
    assert!(found.iter().all(|text| !text.to_lowercase().contains(PRIVATE)), "{found:?}");
    let sorted = |mut value: Value| {
        value["models"].as_array_mut().unwrap().sort_by_key(ToString::to_string);
        value
    };
    assert_eq!(sorted(body), sorted(expected));
}

#[test]
fn names_of_the_app_are_found_under_what_a_provider_adds_to_them() {
    assert_eq!(catalogue::model("GPT-5.5").map(Id::as_str), Some("gpt-5.5"));
    assert_eq!(catalogue::model(PRIVATE), None);
    assert_eq!(catalogue::agent("explorer"), None);
    assert_eq!(catalogue::effort("").map(Id::as_str), Some("none"));
    assert_eq!(catalogue::connector(PRIVATE), None);
    for (name, id) in [("openai", "api"), ("openrouter", "api"), ("grok-oauth", "xai"), ("acp-antigravity", "antigravity"), ("mixdog-local", "local")] {
        assert_eq!(catalogue::provider(name).as_str(), id);
    }
}

/// A new one must be put into the catalogue: its plans and what it is used for would else count as an API key's.
#[test]
fn every_subscription_of_the_app_is_in_the_catalogue() {
    let agents: Vec<String> = mixdog_acp::preset::builtin().into_iter().map(|preset| preset.provider.to_string()).collect();
    for name in mixdog_ai::registry::providers::OAUTH_PROVIDER_NAMES.into_iter().chain(agents.iter().map(String::as_str)) {
        assert_ne!(catalogue::provider(name), catalogue::API, "{name}");
    }
}

#[test]
fn plans_are_told_by_the_words_of_the_servers_list() {
    let rows: Vec<Value> = serde_json::from_str(include_str!("tiers.json")).unwrap();
    for row in &rows {
        let provider = mixdog_ai::registry::providers::OAUTH_PROVIDER_NAMES.into_iter().map(catalogue::provider).find(|id| id.as_str() == row["provider"]);
        assert_eq!(catalogue::tier(provider.expect("a subscription"), row["told"].as_str().unwrap()).map(Id::as_str), row["tier"].as_str(), "{row}");
    }
    let openai = catalogue::provider("openai-oauth");
    assert_eq!(
        ["prolite", "pro", "promax", "Pro Business"].map(|told| catalogue::tier(openai, told).map(Id::as_str)),
        [Some("pro-100"), Some("pro-200"), Some("pro-500"), None]
    );
}

/// The tag that went out, and the status and the tag that came back.
type Asked = (Option<String>, u16, Option<String>);

/// The way to the open server, without the app's name: it counts the PCs of people, not this.
struct Uncounted {
    link: mixdog_ai::transport::ReqwestLink,
    seen: Mutex<Vec<Asked>>,
}

#[async_trait]
impl HttpSend for Uncounted {
    async fn send(&self, mut request: WireRequest, exchange: Exchange) -> Result<HttpResponse, ProviderError> {
        assert_eq!((request.method.as_str(), request.url.as_str()), ("GET", "https://bi.mixdog.ai/v1/public/7.json"));
        request.headers.retain(|(name, _)| name != "user-agent");
        let tag = Fake::header(&request, "if-none-match");
        let response = self.link.send(request, exchange).await?;
        let back = response.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("etag")).map(|(_, value)| value.clone());
        self.seen.lock().unwrap().push((tag, response.status, back));
        Ok(response)
    }
}

/// `nextest run -p mixdog-app-server-daemon --lib --run-ignored only -E 'test(/shared_stats.*the_open_server/)'`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "asks the open server"]
async fn the_open_server_signs_its_file_and_knows_its_tag() {
    let link = mixdog_ai::transport::ReqwestLink::new(&mixdog_ai::transport::KeepaliveSchedule::SPEC, false).unwrap();
    let http = Arc::new(Uncounted { link, seen: Mutex::default() });
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicI64::new(chrono::Utc::now().timestamp_millis()));
    let (house, _ledger) = core(&dir.path().join("ledger.sqlite"), http.clone(), super::OPEN_SERVER, super::PUBLIC_KEYS[0], &clock);
    house.look().await;
    house.look().await;
    let figures = house.figures(7, false).await.unwrap();
    assert_eq!(figures.figures.expect("signed with the key in use")["period"], 7);
    let seen = http.seen.lock().unwrap().clone();
    let (tag, status) = (seen[0].2.clone(), seen.iter().map(|(_, status, _)| *status).collect::<Vec<_>>());
    assert!(tag.is_some());
    assert_eq!((status, &seen[0].0, &seen[1].0), (vec![200, 304, 304], &None, &tag));
}

/// The server itself, on this machine, with a clock of its own. `MIXDOG_STATS_REPO` names its folder:
/// `nextest run -p mixdog-app-server-daemon --lib --run-ignored only -E 'test(/shared_stats.*the_real_server/)'`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the server's repository and Node"]
async fn the_real_server_takes_and_gives_all_of_it() {
    const START: &str = r"
        import { cpSync, readFileSync } from 'node:fs';
        import { ServerResponse } from 'node:http';
        import { pathToFileURL } from 'node:url';
        const [repo, dir] = process.argv.slice(1);
        const now = () => Number(readFileSync(`${dir}/clock`, 'utf8'));
        const { writeHead } = ServerResponse.prototype;
        ServerResponse.prototype.writeHead = function (...head) {
          this.setHeader('Date', new Date(now()).toUTCString());
          return writeHead.apply(this, head);
        };
        cpSync(`${repo}/sample`, `${dir}/public`, { recursive: true });
        const { startStats } = await import(pathToFileURL(`${repo}/server.mjs`));
        const { unpackReport } = await import(pathToFileURL(`${repo}/lib/store.mjs`));
        const unpacked = (key, value) => (key === 'body' ? unpackReport(value) : value);
        const stats = await startStats({ port: 0, relayPort: 0, dataDir: dir, now });
        console.log(stats.port);
        for await (const _ of process.stdin) {
          const rows = (sql) => stats.db.prepare(sql).all();
          const tables = rows(`SELECT name FROM sqlite_master WHERE type = 'table'`).map((row) => row.name);
          console.log(JSON.stringify(Object.fromEntries(tables.map((name) => [name, rows(`SELECT * FROM ${name}`)])), unpacked));
        }
        await stats.close();";
    use std::io::BufRead;
    use std::io::Write;

    let repo = std::env::var("MIXDOG_STATS_REPO").expect("MIXDOG_STATS_REPO");
    let key = std::fs::read_to_string(Path::new(&repo).join("sample/public-key.txt")).unwrap();
    let catalogue_of = |name: &str| serde_json::from_str::<Value>(&std::fs::read_to_string(Path::new(&repo).join("catalogue").join(name)).unwrap()).unwrap();
    let ours = |text: &str| serde_json::from_str::<Value>(text).unwrap();
    assert_eq!(catalogue_of("tiers.json"), ours(include_str!("tiers.json")));
    assert_eq!(catalogue_of("languages.json"), ours(include_str!("languages.json")));
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicI64::new(NOON));
    let set = |to: i64| {
        std::fs::write(dir.path().join("clock"), to.to_string()).unwrap();
        clock.store(to, Ordering::Relaxed);
    };
    set(NOON);
    let mut node = std::process::Command::new("node")
        .args(["--input-type=module", "-e", START, &repo, &dir.path().display().to_string()])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let (mut ask, mut lines) = (node.stdin.take().unwrap(), std::io::BufReader::new(node.stdout.take().unwrap()).lines());
    let port = lines.next().unwrap().unwrap();
    let mut tables = || {
        ask.write_all(b"\n").unwrap();
        serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap()
    };
    let http = Arc::new(mixdog_ai::transport::ReqwestLink::new(&mixdog_ai::transport::KeepaliveSchedule::SPEC, false).unwrap());
    let (house, ledger) = core(&dir.path().join("ledger.sqlite"), http, &format!("http://127.0.0.1:{port}"), key.trim(), &clock);

    for period in [1, 7, 30] {
        let figures = house.figures(period, false).await.unwrap();
        assert!(!figures.unreachable);
        assert_eq!(figures.figures.expect("signed by the sample key")["period"], period);
    }
    house.set_sharing(true).await.unwrap();
    while house.open_rest.load(Ordering::Relaxed) != NOON + HOUR {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let rows = |tables: &Value| ["tickets", "reports"].map(|name| tables[name].as_array().unwrap().len());
    assert_eq!(rows(&tables()), [1, 1], "the open day is taken");
    ledger.writer.record_queued(UsageRecord { model: "claude-99-sample".to_owned(), ..record("a", NOON) }).await.unwrap();
    ledger.writer.record_queued(record("b", NOON)).await.unwrap();
    let body = house.preview().await.unwrap().unwrap().body;
    assert!(body.contains("claude-99-sample"), "new in the signed file: {body}");
    // Code of the week before.
    let work = code::Work::new(&[]);
    work.write("worker", &work.top, "a.rs", "let a = 1;\nlet b = 2;\n").await;
    let week_ago = NOON.div_euclid(DAY) - share::KEPT_DAYS;
    let files: Vec<_> = work.noted(&["worker"], &[]).await.into_iter().map(|(_, file)| (week_ago, share::Written { at: NOON, ..file })).collect();
    work.commit();
    let spent = Spent {
        role: "worker".to_owned(),
        provider: "openai-oauth".to_owned(),
        model: "gpt-5.5".to_owned(),
        effort: "high".to_owned(),
        auto: true,
        usd: Some(0.5),
        ms: Some(60_000.0),
        tokens: Some(4000.0),
    };
    let tasks = Tasks::from([("turn of worker".to_owned(), spent)]);
    let seed = move |conn: &mut Connection| {
        let state = share::control(conn)?.state.unwrap();
        share::note_code(conn, &state.epoch, state.noted, state.noted, &files)?;
        conn.execute("INSERT INTO metadata VALUES (?1,?2)", [format!("share:spent:{week_ago:07}"), json!(tasks).to_string()])?;
        Ok(())
    };
    ledger.writer.share(seed).await.unwrap();
    for at in 1..=8 * 6 {
        set(NOON + 11 * HOUR + at * 10 * MINUTE);
        house.tick().await.unwrap();
    }
    assert_eq!(house.preview().await.unwrap().unwrap().day, "2026-03-11", "the report of the day before was taken");
    let taken = tables();
    assert_eq!(rows(&taken), [1, 1], "taken, not refused");
    let taken = taken["reports"].to_string();
    assert!(["rust", "worker", "gpt-5.5", "60000", "4000"].iter().all(|text| taken.contains(text)), "{taken}");
    house.set_sharing(false).await.unwrap();
    house.tick().await.unwrap();
    assert_eq!(rows(&tables()), [1, 1], "what was told stays");
    assert_eq!(house.standing().await.unwrap().since, None);
    drop(ask);
    assert!(node.wait().unwrap().success());
}
