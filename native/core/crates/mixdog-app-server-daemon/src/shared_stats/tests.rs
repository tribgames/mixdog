#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "fixture I/O")]

use std::collections::BTreeSet;
use std::collections::HashMap;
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
use mixdog_ai::accounts::AccountStore;
use mixdog_ai::oauth::CredentialIo;
use mixdog_ai::transport::BodyStream;
use mixdog_ai::transport::Exchange;
use mixdog_ai::transport::HttpResponse;
use mixdog_ai::transport::HttpSend;
use mixdog_core::run_host::workflow_surface::FeatureFacts;
use mixdog_core_api::domain::login::LoginFlow;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::TransportFault;
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_core_domains::domains::ai_account::collaborators::OAuthProvider;
use mixdog_core_domains::domains::ai_account::usage::LedgerAccess;
use mixdog_ledger::LedgerError;
use mixdog_ledger::append::UsageRecord;
use mixdog_ledger::db::Connection;
use mixdog_ledger::ledger::UsageLedger;
use mixdog_ledger::quota::QuotaReading;
use mixdog_ledger::quota::QuotaSample;
use mixdog_ledger::quota::Worth;
use mixdog_ledger::quota::record_quota_samples;
use mixdog_ledger::reader::UsageReader;
use mixdog_ledger::refresh::Pricer;
use mixdog_ledger::refresh::UsageRefresher;
use mixdog_ledger::share;
use mixdog_ledger::share::Counted;
use mixdog_ledger::share::Spent;
use mixdog_ledger::share::Standing;
use mixdog_ledger::share::Tasks;
use mixdog_ledger::writer::UsageWriter;
use mixdog_store::sqlite::TurnWorked;
use ring::signature::KeyPair;
use serde_json::Value;
use serde_json::json;

use super::catalogue;
use super::catalogue::Id;
use super::code::Code;
use super::code::Copied;
use super::house::AT_ONCE;
use super::house::AppFacts;
use super::house::Began;
use super::house::House;
use super::house::Known;
use super::house::Made;
use super::house::Parts;
use super::house::Past;
use super::house::Turn;
use super::published::Page;
use super::report::AccountPlan;
use super::report::MEASURE;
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

const WEEK: Page = Page::Period("7");

/// What the person's own names look like; none of it may leave.
const PRIVATE: &str = "kimcorp";

pub(super) struct OneChunk(pub(super) Option<Bytes>);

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
    /// The files of days, by their names. Each request for one is answered once [`AT_ONCE`] are under way.
    days: Mutex<HashMap<String, String>>,
    together: tokio::sync::Barrier,
    /// How many of them are under way, and were at most.
    under_way: Mutex<(usize, usize)>,
    /// The seconds after which a refused one may come again, where it says so.
    named: AtomicI64,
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
        let of_day = self.days.lock().unwrap().get(request.url.rsplit('/').next().unwrap()).cloned();
        if of_day.is_some() {
            {
                let mut under_way = self.under_way.lock().unwrap();
                *under_way = (under_way.0 + 1, under_way.1.max(under_way.0 + 1));
            }
            self.together.wait().await;
            self.under_way.lock().unwrap().0 -= 1;
        }
        let now = self.clock.load(Ordering::Relaxed) + self.ahead.load(Ordering::Relaxed);
        let mut headers = vec![("date".to_owned(), chrono::DateTime::from_timestamp_millis(now).unwrap().to_rfc2822())];
        let issued = 1 + self.seen("POST").len();
        let refused = if request.method == "GET" { None } else { self.refusals.lock().unwrap().pop_front() };
        let named = self.named.load(Ordering::Relaxed);
        if named > 0 && refused.is_some() {
            headers.push(("retry-after".to_owned(), named.to_string()));
        }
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
                let file = of_day.or_else(|| self.file.lock().unwrap().clone());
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
/// The accounts that are signed in: which one, its provider, its plan and how far its week is used up.
static ACCOUNTS: Mutex<Vec<(&str, &str, &str, u32)>> = Mutex::new(Vec::new());
/// What is on cannot be read.
static SETUP_FAILS: AtomicBool = AtomicBool::new(false);

fn id(id: Option<Id>) -> Id {
    id.unwrap()
}

#[async_trait]
impl AppFacts for App {
    async fn setup(&self) -> Option<Setup> {
        let setup = Setup { extensions: BTreeSet::from([id(catalogue::extension("git"))]), connectors: BTreeSet::from([id(catalogue::connector("gmail"))]) };
        (!SETUP_FAILS.load(Ordering::Relaxed)).then_some(setup)
    }

    async fn plans(&self, known: &Known, _: (i64, i64)) -> Vec<AccountPlan> {
        let accounts = ACCOUNTS.lock().unwrap().clone();
        let plan = |(account, provider, told, week): (&str, &str, &str, u32)| {
            // The limit has not moved since.
            if let Some(known) = known.of(account).filter(|known| known.row.week_pct == Some(week)) {
                return known.clone();
            }
            PLANS_READ.fetch_add(1, Ordering::Relaxed);
            let provider = catalogue::provider(provider);
            let tier = catalogue::tier(provider, told).unwrap_or(catalogue::NO_TIER);
            let row = PlanRow { provider, tier, week_pct: Some(week), usd_per_pct: Some(3.1), fable_usd_per_pct: None };
            AccountPlan { account: account.to_owned(), row, worth: None }
        };
        accounts.into_iter().map(plan).collect()
    }

    async fn plans_at(&self, days: &[(i64, i64)]) -> Vec<Vec<AccountPlan>> {
        vec![self.plans(&Known::default(), (0, 0)).await; days.len()]
    }

    async fn named(&self) -> BTreeSet<String> {
        let accounts = ACCOUNTS.lock().unwrap().clone();
        accounts.into_iter().filter(|(_, provider, told, _)| catalogue::tier(catalogue::provider(provider), told).is_some()).map(|of| of.0.to_owned()).collect()
    }

    async fn past(&self, session: &str, _: (i64, i64), made: Made) -> Option<Past> {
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

    async fn copied(&self, _: &str) -> Option<Copied> {
        None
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
            named: 0.into(),
            seen: Mutex::default(),
            file: Mutex::default(),
            days: Mutex::default(),
            together: tokio::sync::Barrier::new(AT_ONCE),
            under_way: Mutex::default(),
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

    /// Lets `minutes` pass, with a look at the published file every five and one at the open day after each.
    async fn looking(&self, minutes: i64) {
        for minute in 0..minutes {
            if minute % 5 == 0 {
                self.house.look().await;
            }
            self.minutes(1).await;
        }
    }

    /// Lets `minutes` pass, with a look at the open day after each.
    async fn minutes(&self, minutes: i64) {
        for _ in 0..minutes {
            self.clock.fetch_add(MINUTE, Ordering::Relaxed);
            self.house.tell().await.unwrap();
        }
    }

    /// The day and the body of each report that went out, and that each has a higher revision than the one of its day before.
    fn reports(&self) -> Vec<(String, Value)> {
        let mut last: HashMap<String, u64> = HashMap::new();
        let read = |request: WireRequest| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            let revision = body["rev"].as_u64().unwrap();
            let day = request.url.rsplit('/').next().unwrap().to_owned();
            let before = last.insert(day.clone(), revision).unwrap_or_default();
            assert!(revision > before, "{revision} after {before}");
            (day, body)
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

/// Counts beside the live requests what no request of a test brings: the end of a task, noted code.
fn put(rig: &Rig, key: &str, value: &impl serde::Serialize) {
    let conn = Connection::open(rig.dir.path().join("ledger.sqlite")).unwrap();
    conn.execute("INSERT INTO metadata VALUES (?1,?2)", [key, &serde_json::to_string(value).unwrap()]).unwrap();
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
    Counted::end(turn.to_owned(), String::new(), Some(ms), true).1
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
    let figures = rig.house.figures(&WEEK, true).await.unwrap();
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
    assert_eq!(shown.body, sent(&open.body, 3), "behind that of the new day");
    assert_eq!(rig.stored("share:row:").len(), 1, "what it was made of stays");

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
    assert_eq!((sent.len(), open.len()), (1, 2), "the new day without use, and with it");
    assert_eq!(Fake::header(&sent[0], "authorization").as_deref(), Some("Bearer ticket-1.secret"));
    assert_eq!(String::from_utf8(sent[0].body.clone()).unwrap(), shown.body);
    assert_eq!(rig.house.preview().await.unwrap().unwrap().day, "2026-03-11");
}

/// The session of [`record`] is the Lead's, with a turn begun at each of `turns`.
fn worked(turns: &[i64]) {
    worked_until(&turns.iter().map(|at| (*at, None)).collect::<Vec<_>>());
}

/// The same, with when each came to its end and how long it was at work.
fn worked_until(turns: &[(i64, Option<(i64, i64)>)]) {
    let sent = Some(["anthropic-oauth", "claude-opus-4-5", "xhigh"].map(str::to_owned).into());
    let over = |(at, ms): (i64, i64)| TurnWorked { at, ms: Some(ms), tools: true };
    let turns = turns
        .iter()
        .map(|(at, ended)| Began { at: *at, turn: format!("turn at {at}"), of: None, sent: sent.clone(), ended: ended.map(over), used: Vec::new() })
        .collect();
    *PASTS.lock().unwrap() = vec![(format!("{PRIVATE}-session"), Past { role: "lead".to_owned(), source: "lead".to_owned(), turns, others: Vec::new() })];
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
async fn all_is_told_again_under_a_new_ticket_where_the_server_lost_the_old() {
    let rig = Rig::new("http://stats");
    worked(&[NOON - 4 * DAY]);
    rig.record(record("before", NOON - 3 * DAY)).await;
    rig.join().await;
    rig.request("a").await;
    rig.server.refusals.lock().unwrap().push_back(401);
    rig.minutes(61).await;
    rig.house.tick().await.unwrap();
    let told = |request: &WireRequest| (request.url.rsplit('/').next().unwrap().to_owned(), requests(&serde_json::from_slice(&request.body).unwrap()));
    let anew = Some("Bearer ticket-2.secret".to_owned());
    let sent: Vec<_> = rig.server.seen("PUT").iter().filter(|request| Fake::header(request, "authorization") == anew).map(told).collect();
    assert_eq!(sent, [("2026-03-10".to_owned(), 1), ("2026-03-07".to_owned(), 1)]);
}

/// Leaves what was told last, and what is kept of the closed days, as a build that measured another way did.
fn told_measuring_otherwise(rig: &Rig) {
    let conn = Connection::open(rig.dir.path().join("ledger.sqlite")).unwrap();
    let (told, kept) = (|measure: u32| format!(r#"\"measure\":{measure}"#), |measure: u32| format!(r#""measure":{measure}"#));
    let otherwise = "UPDATE metadata SET value=replace(replace(value,?1,?2),?3,?4) WHERE key='share:ctl:state' OR key LIKE 'share:day:%'";
    conn.execute(otherwise, [told(MEASURE), told(MEASURE - 1), kept(MEASURE), kept(MEASURE - 1)]).unwrap();
}

/// The bodies that went out for a day.
fn of_day(rig: &Rig, day: &str) -> Vec<Value> {
    rig.reports().into_iter().filter(|(of, _)| of == day).map(|(_, body)| body).collect()
}

/// Provider, plan and week of the accounts in a report.
fn accounts_in(body: &Value) -> Vec<(&str, &str, u64)> {
    let plans = body["plans"].as_array().unwrap();
    plans.iter().map(|row| (row["provider"].as_str().unwrap(), row["tier"].as_str().unwrap(), row["weekPct"].as_u64().unwrap())).collect()
}

#[tokio::test]
async fn every_connected_account_has_a_row_in_every_report_used_or_not() {
    let rig = Rig::new("http://stats");
    let accounts = [
        ("account-1", "anthropic-oauth", "Max", 80),
        ("account-2", "anthropic-oauth", "Max", 5),
        ("account-3", "openai-oauth", "", 30),
        ("account-4", "muse-code-oauth", "Power", 40),
    ];
    let rows = [("anthropic", "max", 5), ("anthropic", "max", 80), ("meta", "power", 40), ("openai", "", 30)];
    *ACCOUNTS.lock().unwrap() = accounts.to_vec();
    worked(&[NOON - 2 * DAY]);
    rig.record(record("before", NOON - DAY)).await;
    rig.join_telling().await;
    rig.request("a").await;
    rig.minutes(61).await;
    let told = rig.reports();
    assert_eq!(told.iter().map(|(day, _)| day.as_str()).collect::<Vec<_>>(), ["2026-03-10", "2026-03-10"]);
    assert!(told.iter().all(|(_, body)| accounts_in(body) == rows), "{told:?}");
    assert!(rig.server.seen("PUT").iter().all(|request| !String::from_utf8_lossy(&request.body).contains("account")));
    assert_eq!(PLANS_READ.load(Ordering::Relaxed), accounts.len(), "once for the day");

    // Another order, and a request that changes no row: the report says the same.
    ACCOUNTS.lock().unwrap().reverse();
    let mut own = record("b", rig.now());
    own.share.as_mut().unwrap().role = format!("{PRIVATE}-agent");
    rig.record(own).await;
    rig.minutes(61).await;
    assert_eq!(rig.reports().len(), told.len());

    // After an update that measures another way they are read anew, though the day is not over.
    told_measuring_otherwise(&rig);
    rig.request("e").await;
    rig.minutes(61).await;
    assert_eq!(PLANS_READ.load(Ordering::Relaxed), 2 * accounts.len());
    let told = rig.reports();

    // Joining again, the days that were not closed have the accounts of now.
    rig.house.set_sharing(false).await.unwrap();
    rig.request("c").await;
    rig.clock.fetch_add(DAY, Ordering::Relaxed);
    rig.request("d").await;
    rig.clock.fetch_add(DAY, Ordering::Relaxed);
    *ACCOUNTS.lock().unwrap() = vec![("account-1", "anthropic-oauth", "Max", 7), ("account-5", "grok-oauth", "", 9)];
    worked(&[NOON - 2 * DAY, NOON, NOON + DAY]);
    rig.join_telling().await;
    rig.house.tick().await.unwrap();
    let again = rig.reports().split_off(told.len());
    let again: Vec<_> = again.iter().map(|(day, body)| (day.as_str(), accounts_in(body))).collect();
    assert_eq!(again, ["2026-03-12", "2026-03-11", "2026-03-10", "2026-03-09"].map(|day| (day, vec![("anthropic", "max", 7), ("xai", "", 9)])));
}

#[tokio::test]
async fn new_use_is_told_soon_once_the_hour_is_over_and_its_limits_are_those_read_last() {
    let rig = Rig::new("http://stats");
    let read = |week: u32| *ACCOUNTS.lock().unwrap() = vec![("account-1", "anthropic-oauth", "Max", week)];
    read(20);
    rig.join().await;
    rig.request("a").await;
    rig.minutes(61).await;
    assert_eq!(rig.reports().len(), 1);
    // Nothing new when the hour is over, and for a while after it.
    rig.minutes(75).await;
    assert_eq!(rig.reports().len(), 1);
    rig.request("b").await;
    read(23);
    rig.minutes(5).await;
    let told = rig.reports();
    assert_eq!(told.len(), 2);
    assert_eq!((requests(&told[1].1), accounts_in(&told[1].1)), (2, vec![("anthropic", "max", 23)]));
    // Within the hour the next waits for its end.
    rig.request("c").await;
    rig.minutes(50).await;
    assert_eq!(rig.reports().len(), 2);
    rig.minutes(10).await;
    assert_eq!(rig.reports().len(), 3);
}

#[tokio::test]
async fn what_waits_goes_out_once_the_server_is_back_and_not_before_the_time_it_named() {
    let refused = |rig: &Rig, times: usize| rig.server.refusals.lock().unwrap().extend(std::iter::repeat_n(503, times));
    let retry = |rig: &Rig| rig.stored("share:ctl:retry").pop().map(|row| serde_json::from_str::<Value>(row.split_once('=').unwrap().1).unwrap());
    let rig = Rig::new("http://stats");
    rig.join().await;
    rig.house.look().await;
    // A night without it.
    rig.server.away.store(true, Ordering::Relaxed);
    refused(&rig, 6);
    rig.request("a").await;
    while !rig.server.refusals.lock().unwrap().is_empty() {
        rig.looking(5).await;
    }
    let (at, tried) = (retry(&rig).unwrap()["at"].as_i64().unwrap(), rig.reports().len());
    assert!(at - rig.now() > 3 * HOUR);
    rig.looking(60).await;
    assert_eq!(rig.reports().len(), tried);
    rig.server.away.store(false, Ordering::Relaxed);
    rig.house.look().await;
    let soon = retry(&rig).unwrap()["at"].as_i64().unwrap() - rig.now();
    assert!((0..=15 * MINUTE).contains(&soon), "{soon}");
    rig.looking(16).await;
    assert_eq!((rig.reports().len(), retry(&rig)), (tried + 1, None));

    // It gives its files and refuses the reports: brought forward once, not with every look.
    refused(&rig, 40);
    rig.request("b").await;
    rig.looking(12 * 60).await;
    let tried = 40 - rig.server.refusals.lock().unwrap().len();
    assert!((5..=9).contains(&tried), "{tried}");

    // It says when.
    let rig = Rig::new("http://stats");
    rig.join().await;
    rig.server.named.store(3 * 3600, Ordering::Relaxed);
    refused(&rig, 1);
    rig.request("a").await;
    while retry(&rig).is_none() {
        rig.minutes(1).await;
    }
    let tried = rig.reports().len();
    rig.looking(179).await;
    assert_eq!(rig.reports().len(), tried);
    rig.looking(17).await;
    assert_eq!(rig.reports().len(), tried + 1);
}

#[tokio::test]
async fn days_that_ended_while_the_pc_was_off_have_the_accounts_too() {
    let rig = Rig::new("http://stats");
    *ACCOUNTS.lock().unwrap() = vec![("account-1", "anthropic-oauth", "Max", 80), ("account-2", "anthropic-oauth", "", 5)];
    rig.join().await;
    for id in ["a", "b"] {
        rig.clock.fetch_add(DAY, Ordering::Relaxed);
        rig.request(id).await;
    }
    rig.clock.fetch_add(DAY, Ordering::Relaxed);
    let read = PLANS_READ.load(Ordering::Relaxed);
    rig.house.tick().await.unwrap();
    assert_eq!(PLANS_READ.load(Ordering::Relaxed) - read, 2, "each account once for all of these days");
    rig.pass(7 * HOUR).await;
    let reports = rig.reports();
    let days: BTreeSet<_> = reports.iter().map(|(day, _)| day.as_str()).collect();
    assert!(days.is_superset(&BTreeSet::from(["2026-03-11", "2026-03-12"])), "{days:?}");
    assert!(reports.iter().all(|(_, body)| accounts_in(body) == [("anthropic", "", 5), ("anthropic", "max", 80)]), "{reports:?}");
}

#[tokio::test]
async fn a_day_told_of_before_an_update_that_measures_another_way_closes_with_the_accounts_read_anew() {
    let rig = Rig::new("http://stats");
    *ACCOUNTS.lock().unwrap() = vec![("account-1", "anthropic-oauth", "Max", 80)];
    rig.join().await;
    rig.request("a").await;
    rig.minutes(61).await;
    let of_the_day = || rig.reports().into_iter().filter(|(day, _)| day == "2026-03-10").map(|(_, body)| body).next_back().unwrap();
    assert_eq!(accounts_in(&of_the_day()), [("anthropic", "max", 80)]);
    rig.request("b").await;
    told_measuring_otherwise(&rig);
    *ACCOUNTS.lock().unwrap() = vec![("account-1", "anthropic-oauth", "Max", 7)];
    rig.clock.fetch_add(2 * DAY, Ordering::Relaxed);
    rig.house.tick().await.unwrap();
    rig.pass(7 * HOUR).await;
    assert_eq!(accounts_in(&of_the_day()), [("anthropic", "max", 7)]);
}

#[tokio::test]
async fn a_day_closed_long_after_it_was_told_of_last_has_the_limits_of_its_end() {
    let rig = Rig::new("http://stats");
    *ACCOUNTS.lock().unwrap() = vec![("account-1", "anthropic-oauth", "Max", 80)];
    rig.join().await;
    rig.request("a").await;
    rig.minutes(61).await;
    // Read until that day ended; since then another account signed in.
    *ACCOUNTS.lock().unwrap() = vec![("account-1", "anthropic-oauth", "Max", 85), ("account-2", "openai-oauth", "", 1)];
    rig.clock.fetch_add(2 * DAY, Ordering::Relaxed);
    rig.house.tick().await.unwrap();
    rig.pass(7 * HOUR).await;
    assert_eq!(accounts_in(of_day(&rig, "2026-03-10").last().unwrap()), [("anthropic", "max", 85)]);
}

#[tokio::test]
async fn a_day_on_which_what_is_on_cannot_be_read_has_what_was_told_last_or_nothing_of_it() {
    for was_told in [true, false] {
        SETUP_FAILS.store(!was_told, Ordering::Relaxed);
        let rig = Rig::new("http://stats");
        rig.join_telling().await;
        rig.request("a").await;
        SETUP_FAILS.store(true, Ordering::Relaxed);
        rig.minutes(61).await;
        rig.clock.fetch_add(DAY, Ordering::Relaxed);
        rig.house.tick().await.unwrap();
        rig.pass(7 * HOUR).await;
        assert!(rig.stored("share:day:").len() == 1, "it is closed");
        let off = |id: &str| if was_told { json!([{ "id": id, "used": false }]) } else { Value::Null };
        let told = of_day(&rig, "2026-03-10");
        assert!(told.len() > 1 && told.iter().all(|body| body["extensions"] == off("git") && body["connectors"] == off("gmail")), "{told:?}");
    }
}

/// A provider whose accounts are described as given, by id; any other is signed out.
struct SignIns(&'static str, Vec<(String, Value)>);

#[async_trait]
impl OAuthProvider for SignIns {
    fn id(&self) -> &'static str {
        self.0
    }

    async fn describe(&self, account: &str) -> Value {
        let own = self.1.iter().find(|(id, _)| id == account);
        own.map_or_else(|| json!({ "authenticated": false }), |(_, described)| described.clone())
    }

    async fn forget(&self, _: &str) -> Result<Value, String> {
        unreachable!()
    }

    fn login_flow(&self, _: &str) -> Option<Arc<dyn LoginFlow>> {
        None
    }
}

#[tokio::test]
async fn an_account_that_is_signed_in_is_one_whichever_ids_it_has() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let store = AccountStore::new(dir.path().to_path_buf(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
    let [one, two, out, other] = std::array::from_fn(|_| mixdog_ai::accounts::new_account_id());
    for (provider, id) in [("anthropic-oauth", &one), ("anthropic-oauth", &two), ("anthropic-oauth", &out), ("acp-antigravity", &other)] {
        store.register(provider, id, "", provider == "acp-antigravity").await.unwrap();
    }
    let named = |name: &str, plan: &str| json!({ "authenticated": true, "identityId": name, "plan": plan });
    let providers: Vec<Arc<dyn OAuthProvider>> = vec![
        Arc::new(SignIns("anthropic-oauth", vec![(one, named("a", "max")), (two, named("b", "max"))])),
        // In no list.
        Arc::new(SignIns("grok-oauth", vec![("default".to_owned(), json!({ "authenticated": true }))])),
        Arc::new(SignIns("acp-antigravity", vec![("default".to_owned(), named("g", "free-tier")), (other, named("h", "g1-pro-tier"))])),
        // The one of them again, with its plan.
        Arc::new(SignIns("antigravity-oauth", vec![("default".to_owned(), named("g", "g1-ultra-tier"))])),
        // None of the subscriptions the statistics are of.
        Arc::new(SignIns("cursor-oauth", vec![("default".to_owned(), named("c", "Ultra"))])),
        Arc::new(SignIns("opencode-go-oauth", vec![("default".to_owned(), named("o", "go"))])),
        Arc::new(SignIns("command-code-oauth", vec![("default".to_owned(), named("m", "pro"))])),
    ];
    let accounts = super::host::each_once(super::host::signed_in(&store, &providers).await);
    let rows: Vec<_> = accounts.iter().map(|account| (account.subscription.as_str(), account.tier.as_str())).collect();
    assert_eq!(rows, [("anthropic", "max"), ("anthropic", "max"), ("antigravity", "ai-ultra-20x"), ("antigravity", "ai-pro"), ("xai", "")]);
    assert_eq!(accounts.iter().map(super::host::Connected::key).collect::<BTreeSet<_>>().len(), rows.len());
    let twice = ["antigravity-oauth", "acp-antigravity"].map(|provider| (provider.to_owned(), "default".to_owned()));
    assert_eq!(accounts[2].sign_ins(), twice, "its limit and its requests are recorded under both");
}

#[tokio::test]
async fn an_account_signed_in_twice_has_the_limit_read_last_and_the_worth_of_all_its_requests() {
    let rig = Rig::new("http://stats");
    let midnight = NOON - 12 * HOUR;
    let sign_ins = ["antigravity-oauth", "acp-antigravity"];
    let read = |provider: &str, ts: i64, used_pct: f64| {
        let sample = QuotaSample { ts, used_pct, reset_at: Some(midnight + 7 * DAY) };
        let reading = QuotaReading { provider: provider.to_owned(), account: "default".to_owned(), label: "7D".to_owned(), rolling: false, sample };
        record_quota_samples(&mut Connection::open(rig.dir.path().join("ledger.sqlite")).unwrap(), &[reading]).unwrap();
    };
    sign_ins.iter().for_each(|provider| read(provider, midnight, 0.0));
    for point in 1..=20 {
        let at = midnight + point * 20 * MINUTE;
        for (provider, minutes, usd) in [(sign_ins[0], 2, 2.0), (sign_ins[1], 1, 1.0)] {
            let row = record(&format!("{provider} {point}"), at - minutes * MINUTE);
            let (provider, model, account) = (provider.to_owned(), "gemini-3-pro".to_owned(), "default".to_owned());
            rig.record(UsageRecord { provider, model, account, cost_usd: Some(usd), ..row }).await;
        }
        read(sign_ins[1], at, point as f64);
    }
    let conn = Connection::open(rig.dir.path().join("ledger.sqlite")).unwrap();
    let named = |sign_ins: &[&str]| sign_ins.iter().map(|provider| ((*provider).to_owned(), "default".to_owned())).collect::<Vec<_>>();
    let accounts = [named(&sign_ins), named(&sign_ins[1..])];
    let worth = |usd: f64| Worth { usd: Some(usd), fable_usd: None };
    let of = |account: usize, measured: Option<i64>| {
        let (days, measured) = ([(midnight, midnight + DAY)], measured.map(|at| (vec![worth(9.0)], at)));
        super::host::weeks_of(&conn, &accounts[account..=account], &Default::default(), &days, NOON, measured).unwrap()[0][0].0
    };
    assert_eq!([of(0, None), of(1, None)], [(Some(20), worth(3.0)), (Some(20), worth(1.0))]);
    // What was measured stands until the limit moves.
    let moved = midnight + 20 * 20 * MINUTE;
    assert_eq!([of(0, Some(moved)), of(0, Some(moved - 1))], [(Some(20), worth(9.0)), (Some(20), worth(3.0))]);
}

/// It cannot be opened.
struct Shut;

#[async_trait]
impl LedgerAccess for Shut {
    async fn ledger(&self) -> Result<Arc<UsageLedger>, LedgerError> {
        Err(LedgerError::Stopped)
    }
}

#[tokio::test]
async fn a_worth_left_out_for_an_old_reading_or_a_failed_read_is_told_again_though_the_limit_stands_still() {
    let rig = Rig::new("http://stats");
    let (provider, midnight) = ("antigravity-oauth", NOON - 12 * HOUR);
    let read = |ts: i64, used_pct: f64| {
        let sample = QuotaSample { ts, used_pct, reset_at: Some(midnight + 7 * DAY) };
        let reading = QuotaReading { provider: provider.to_owned(), account: "default".to_owned(), label: "7D".to_owned(), rolling: false, sample };
        record_quota_samples(&mut Connection::open(rig.dir.path().join("ledger.sqlite")).unwrap(), &[reading]).unwrap();
    };
    read(midnight, 0.0);
    for point in 1..=20 {
        let at = midnight + point * 20 * MINUTE;
        let (provider, model, account) = (provider.to_owned(), "gemini-3-pro".to_owned(), "default".to_owned());
        rig.record(UsageRecord { provider, model, account, cost_usd: Some(3.0), ..record(&point.to_string(), at - MINUTE) }).await;
        read(at, point as f64);
    }

    let tokens = mixdog_rt::testing::tokens();
    let store = AccountStore::new(rig.dir.path().to_path_buf(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
    let signed_in = json!({ "authenticated": true, "identityId": "g", "plan": "g1-pro-tier" });
    let providers: Vec<Arc<dyn OAuthProvider>> = vec![Arc::new(SignIns(provider, vec![("default".to_owned(), signed_in)]))];
    let day = midnight + 2 * DAY;
    // What a report tells at `hour`, and what is kept of it for the next.
    let tell = async |ledger: &dyn LedgerAccess, hour: i64, known: &Known| {
        let (now, accounts) = (day + hour * HOUR, super::host::signed_in(&store, &providers).await);
        let plans = super::host::plans_of(ledger, &Default::default(), now, accounts, &[(day, day + DAY)], known).await.remove(0);
        let kept = super::report::account_plans_in(&json!({ "plans": plans }).to_string());
        assert_eq!(kept, plans);
        ((plans[0].row.week_pct, plans[0].row.usd_per_pct), Known { plans, at: now })
    };
    let (old, mut known) = tell(&rig.ledger, 5, &Known::default()).await;
    assert_eq!(old, (None, None));
    // Read again, with the same percent: what was measured is told, not measured anew.
    read(day + 6 * HOUR, 20.0);
    assert_eq!(tell(&rig.ledger, 7, &known).await.0, (Some(20), Some(3.0)));
    known.plans[0].worth = Some(Worth { usd: Some(9.0), fable_usd: None });
    let (told, known) = tell(&rig.ledger, 7, &known).await;
    assert_eq!(told, (Some(20), Some(9.0)));

    // What was told before stays while the ledger cannot be read, and is measured anew after it; so is what was never told.
    for (known, meanwhile) in [(known, (Some(20), Some(9.0))), (Known::default(), (None, None))] {
        let (told, known) = tell(&Shut, 8, &known).await;
        assert_eq!(told, meanwhile);
        assert_eq!(tell(&rig.ledger, 9, &known).await.0, (Some(20), Some(3.0)));
    }
}

#[test]
fn a_plan_tells_of_fable_while_it_has_a_limit_for_it() {
    let worth = Worth { usd: Some(30.0), fable_usd: Some(13.0) };
    let week = |fable: Option<i64>| super::host::week_at(NOON, Some((NOON, Some(20.0))), fable.map(|at| (at, None)), worth).1;
    assert_eq!([Some(NOON), Some(NOON - 2 * DAY), None].map(week), [worth, Worth { fable_usd: None, ..worth }, Worth { fable_usd: None, ..worth }]);

    // What is kept of a day says it, and what 1.5.10 kept does not.
    let kept = |row: Value| super::report::account_plans_in(&json!({ "plans": [row] }).to_string()).pop().unwrap().row;
    let mut row = json!({ "account": "a", "provider": "anthropic", "tier": "max", "weekPct": 7, "usdPerPct": 30.0 });
    assert_eq!((kept(row.clone()).usd_per_pct, kept(row.clone()).fable_usd_per_pct), (Some(30.0), None));
    row["fableUsdPerPct"] = json!(13.0);
    assert_eq!(serde_json::to_value(kept(row.clone())).unwrap()["fableUsdPerPct"], row["fableUsdPerPct"]);
}

#[test]
fn an_extension_is_on_where_the_app_gives_its_agents_a_tool_of_it() {
    let on = |agent: Value, facts: FeatureFacts| super::host::extensions(agent.as_object().unwrap(), false, &facts, &|_: &str| None);
    let has = |on: &BTreeSet<Id>| ["git", "visualize", "browser", "memory"].map(|name| on.contains(&id(catalogue::extension(name))));
    // Git was found on the PC, not installed through the app.
    let here = FeatureFacts { git: true, visualize: true, browser: true, ..FeatureFacts::default() };
    let fresh = json!({ "builtins": {} });
    assert_eq!(has(&on(fresh.clone(), here)), [true, true, true, false]);
    assert_eq!(has(&on(fresh, FeatureFacts::default())), [false; 4], "nothing to run them with");
    let off = json!({ "builtins": { "memory": { "installed": true } }, "modules": { "git": { "enabled": false }, "visualize": { "enabled": false } } });
    assert_eq!(has(&on(off, here)), [false, false, true, true]);
}

#[test]
fn the_calls_of_a_message_tell_what_was_used_of_the_built_in_catalogues() {
    let call = |name: &str, arguments: Value| json!({ "id": name, "name": name, "arguments": arguments });
    let calls = [
        call("mcp__gmail__search_messages", json!({})),
        call("mcp__google-calendar-2__list_events", json!({})),
        call("call_tool", json!({ "name": "office", "arguments": {} })),
        call("mcp__kimcorp-crm__office", json!({})),
        call("read", json!({})),
    ];
    assert_eq!(super::host::used_in(&json!({ "role": "assistant", "toolCalls": calls })), ["gmail", "google-calendar", "office"]);
    assert!(super::host::used_in(&json!({ "role": "assistant", "content": "mcp__gmail__search" })).is_empty());
}

#[test]
fn a_plan_is_the_one_told_with_the_limits_before_the_one_a_sign_in_holds() {
    let plan =
        |provider: &str, reading: Option<Value>, described: Value| super::host::plan_of(catalogue::provider(provider), reading.as_ref(), &described).as_str();
    let limits = json!({ "quotaWindows": [] });
    assert_eq!(plan("anthropic-oauth", Some(json!({ "plan": "Ultra" })), json!({ "plan": "max" })), "ultra");
    assert_eq!(plan("openai-oauth", Some(json!({ "planType": "free" })), json!({ "plan": "plus" })), "free", "it has ended");
    let seats = [("team", "business-standard"), ("self_serve_business_prolite", "business-premium"), ("hc", "enterprise"), ("k12", "edu")];
    for (told, tier) in seats {
        assert_eq!(plan("openai-oauth", None, json!({ "plan": told })), tier);
    }
    // Without a weekly limit: a monthly one names its plan as well, and an answer of credits alone is no reading.
    for (told, tier) in [("self_serve_business_usage_based", "business-usage"), ("free", "free"), ("go", "go")] {
        let read = |limits: Value| {
            let answer = json!({ "plan_type": told, "rate_limit": limits, "credits": { "has_credits": true, "unlimited": false, "balance": "5" } });
            mixdog_ai::service::usage_normalize::normalize_openai_wham_usage(&answer, NOON)
        };
        let month = read(json!({ "primary_window": { "used_percent": 3, "limit_window_seconds": 30 * 86_400, "reset_at": 4_070_908_800i64 } }));
        assert_eq!(plan("openai-oauth", Some(month.unwrap()), json!({ "plan": null })), tier);
        assert_eq!([read(Value::Null), read(json!({ "primary_window": null, "secondary_window": null }))], [None, None]);
        assert_eq!(plan("openai-oauth", None, json!({ "plan": told })), tier);
    }
    assert_eq!(plan("grok-oauth", Some(json!({ "plan": "Super" })), json!({ "planId": "8" })), "super");
    assert_eq!(plan("grok-oauth", None, json!({ "planId": "a new number" })), "");
    assert_eq!(plan("grok-oauth", Some(limits), json!({ "plan": "supergrok_heavy" })), "supergrok-heavy");
    assert_eq!(plan("muse-code-oauth", Some(json!({ "tier": "Muse Code Power Usage" })), json!({})), "power");
    assert_eq!(plan("anthropic-oauth", None, json!({ "plan": null })), "");
}

#[tokio::test]
async fn an_unlisted_word_is_logged_once_and_only_for_an_account_left_without_a_plan() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let store = AccountStore::new(dir.path().to_path_buf(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
    let logged = async |provider: &'static str, plan: Value| {
        let row = json!({ "authenticated": true, "identityId": "one", "plan": plan, "planId": "unlisted-id" });
        let twin = json!({ "authenticated": true, "identityId": "one", "plan": "legacy-tier" });
        let providers: Vec<Arc<dyn OAuthProvider>> =
            vec![Arc::new(SignIns(provider, vec![("default".to_owned(), row)])), Arc::new(SignIns("antigravity-oauth", vec![("default".to_owned(), twin)]))];
        super::host::log_unlisted(&super::host::each_once(super::host::signed_in(&store, &providers).await))
    };
    assert_eq!(logged("acp-antigravity", json!("Google AI Pro")).await, 0, "it has a plan");
    assert_eq!(logged("acp-antigravity", json!("standard-tier")).await, 1, "the id, and none of the known words");
    assert_eq!(logged("acp-antigravity", json!("standard-tier")).await, 0, "it was said");
}

#[test]
fn the_id_of_a_plan_decides_over_a_name_two_plans_share() {
    let named = |name: &str| json!({ "plan": name });
    let plan = |reading: Option<Value>, id: Value| {
        let described = json!({ "plan": "Google AI Ultra", "planId": id });
        super::host::plan_of(catalogue::provider("acp-antigravity"), reading.as_ref(), &described).as_str()
    };
    assert_eq!(plan(None, json!("g1-ultra-lite-tier")), "ai-ultra-5x");
    assert_eq!(plan(Some(named("Google AI Ultra")), json!("g1-ultra-tier")), "ai-ultra-20x", "the same name tells no more");
    assert_eq!(plan(Some(named("Google AI Pro")), json!("g1-ultra-tier")), "ai-pro", "another plan since");
    assert_eq!([plan(None, Value::Null), plan(None, json!("g1-new-tier"))], ["ai-ultra"; 2]);
}

#[test]
fn a_sign_in_left_out_counts_as_an_api_and_its_accounts_kept_from_before_are_passed_over() {
    for left_out in ["opencode-go-oauth", "command-code-oauth"] {
        assert_eq!(catalogue::provider(left_out), catalogue::API);
    }
    let row = |provider: &str, tier: &str| json!({ "account": "a", "provider": provider, "tier": tier, "weekPct": 5 });
    let kept = json!({ "plans": [row("opencode", ""), row("meta", "power"), row("command-code", "pro"), row("opencode", "go")] });
    let plans = super::report::account_plans_in(&kept.to_string());
    assert_eq!(plans.iter().map(|plan| (plan.row.provider.as_str(), plan.row.tier.as_str())).collect::<Vec<_>>(), [("meta", "power")]);
}

#[tokio::test]
async fn a_report_under_way_at_leaving_counts_as_told_and_its_failure_holds_nothing_up() {
    for answer in [0, 503] {
        let rig = Rig::new("http://stats");
        worked(&[NOON - 2 * DAY]);
        rig.record(record("before", NOON - DAY)).await;
        rig.join_telling().await;
        *rig.server.leaves.lock().unwrap() = Some(rig.house.clone());
        rig.server.refusals.lock().unwrap().push_back(answer);
        rig.house.tick().await.unwrap();
        assert!(rig.stored("share:ctl:state").is_empty() && rig.stored("share:ctl:retry").is_empty());
        rig.join_telling().await;
        rig.house.tick().await.unwrap();
        assert_eq!(rig.reports().iter().map(|(day, _)| day.as_str()).collect::<Vec<_>>(), ["2026-03-10", "2026-03-09", "2026-03-10"], "{answer}");
    }
}

/// Code a worker wrote in one task, two lines a file, is noted: each file as written at its time, and committed since.
async fn wrote(ledger: &UsageLedger, files: &[(&str, i64)]) -> code::Work {
    let work = code::Work::new(&[]);
    for (path, _) in files {
        work.write("worker", &work.top, path, &format!("let {} = 1;\nlet {}_too = 2;\n", &path[..1], &path[..1])).await;
    }
    let of = 2 * files.len() as u32;
    let noted = work.noted(&["worker"], &[]).await.into_iter().map(|(_, file)| {
        let (_, last) = files.iter().find(|(path, _)| *path == file.path).unwrap();
        (last.div_euclid(DAY), share::Written { at: last - MINUTE, last: *last, of, ..file })
    });
    let noted: Vec<_> = noted.collect();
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
    let tasks = json!(Tasks::from([("turn of worker".to_owned(), spent)])).to_string();
    let seed = move |conn: &mut Connection| {
        let state = share::control(conn)?.state.unwrap();
        share::note_code(conn, &state.epoch, state.noted, state.noted, &noted)?;
        for day in noted.iter().map(|(day, _)| *day).collect::<BTreeSet<_>>() {
            conn.execute("INSERT INTO metadata VALUES (?1,?2)", [&format!("share:spent:{day:07}"), &tasks])?;
        }
        Ok(())
    };
    ledger.writer.share(seed).await.unwrap();
    work
}

/// The lines written and kept in a report, and the time and tokens of the tasks behind them.
fn code_in(body: &Value) -> [u64; 4] {
    let rows = body["code"].as_array().cloned().unwrap_or_default();
    ["written", "kept", "ms", "tokens"].map(|figure| rows.iter().map(|row| row[figure].as_u64().unwrap()).sum())
}

#[tokio::test(flavor = "multi_thread")]
async fn what_no_quiet_moment_comes_for_is_done_beside_the_tasks() {
    let rig = Rig::new("http://stats");
    rig.join_telling().await;
    // The app ended before the days before the consent were told.
    let (house, _ledger) = core(&rig.dir.path().join("ledger.sqlite"), rig.server.clone(), "http://stats", "", &rig.clock);
    let _work = wrote(&rig.ledger, &[("a.rs", NOON - DAY)]).await;
    house.overdue().await.unwrap();
    rig.minutes(59).await;
    assert_eq!(rig.reports().len(), 1, "joining");
    rig.minutes(1).await;
    let reports = rig.reports();
    assert_eq!((reports.len(), code_in(&reports[1].1)), (2, [2, 2, 60_000, 4000]));

    // The days before the consent are looked through for code, and then told of, one by one, a minute after another.
    rig.clock.fetch_add(10 * MINUTE, Ordering::Relaxed);
    let mut minutes = 0;
    while closed_days(&rig) < share::LATE_DAYS as usize {
        rig.clock.fetch_add(MINUTE, Ordering::Relaxed);
        house.overdue().await.unwrap();
        minutes += 1;
    }
    assert!(minutes <= share::LATE_DAYS + 3, "{minutes}");
    rig.request("a").await;
    let before = rig.stored("share:ctl:state");
    rig.clock.fetch_add(HOUR + 9 * MINUTE, Ordering::Relaxed);
    house.overdue().await.unwrap();
    assert_eq!(rig.stored("share:ctl:state"), before, "a quiet moment may still come");
    rig.clock.fetch_add(MINUTE, Ordering::Relaxed);
    house.overdue().await.unwrap();
    assert_ne!(rig.stored("share:ctl:state"), before, "what agents wrote since is noted");
}

fn closed_days(rig: &Rig) -> usize {
    let state: Value = serde_json::from_str(rig.stored("share:ctl:state")[0].split_once('=').unwrap().1).unwrap();
    state["closed"].as_array().unwrap().len()
}

#[tokio::test(flavor = "multi_thread")]
async fn all_days_before_the_consent_are_told_at_once_beside_the_tasks() {
    let rig = Rig::new("http://stats");
    rig.join_telling().await;
    rig.house.overdue().await.unwrap();
    assert_eq!(closed_days(&rig), share::LATE_DAYS as usize);
    let before = rig.stored("share:ctl:state");
    rig.house.overdue().await.unwrap();
    assert_eq!(rig.stored("share:ctl:state"), before, "once");
}

#[tokio::test(flavor = "multi_thread")]
async fn all_days_are_told_anew_when_asked_and_those_whose_sources_go_say_so() {
    let rig = Rig::new("http://stats");
    let days = [("2026-02-18", NOON - 20 * DAY), ("2026-03-09", NOON - DAY)];
    worked(&days.map(|(_, at)| at));
    PASTS.lock().unwrap()[0].1.turns[0].used = vec!["gmail", "office"];
    for (day, at) in days {
        rig.record(record(day, at + MINUTE)).await;
        rig.record(record(&format!("{day} again"), at + 2 * MINUTE)).await;
    }
    rig.join_telling().await;
    rig.request("a").await;
    rig.pass(DAY).await;
    let of = |day: &str| of_day(&rig, day);
    let closed = "2026-03-10";
    let before = [days[0].0, days[1].0, closed].map(|day| of(day).len());
    assert_eq!(before[..2], [1, 1]);

    // `scripts/stats-again.mjs` writes this.
    put(&rig, "share:ctl:again", &true);
    rig.house.overdue().await.unwrap();
    rig.house.tell().await.unwrap();
    let last = [days[0].0, days[1].0, closed].map(|day| of(day).pop().unwrap());
    assert_eq!([days[0].0, days[1].0, closed].map(|day| of(day).len()), before.map(|count| count + 1));
    assert_eq!(last.each_ref().map(|body| body["models"][0]["requests"].clone()), [json!(2), json!(2), json!(1)]);
    // What was on before the consent is not known, and what was used without that tells nothing.
    let off = |id: &str| json!([{ "id": id, "used": false }]);
    assert_eq!(last.each_ref().map(|body| body["extensions"].clone()), [Value::Null, Value::Null, off("git")]);
    assert_eq!(last.each_ref().map(|body| body["connectors"].clone()), [Value::Null, Value::Null, off("gmail")]);
    assert_eq!(last.each_ref().map(|body| body["partial"].clone()), [json!(["code", "models", "providers"]), json!(["code"]), Value::Null]);
    assert_eq!(closed_days(&rig), share::LATE_DAYS as usize);
    let told = rig.reports().len();
    rig.house.overdue().await.unwrap();
    assert_eq!((rig.reports().len(), rig.stored("share:ctl:again").len()), (told, 0), "once");
}

#[tokio::test(flavor = "multi_thread")]
async fn code_counts_for_the_day_its_24_hours_end_on_and_each_file_once() {
    let rig = Rig::new("http://stats");
    rig.join_telling().await;
    // The PC was off when the time of the last one came.
    let files =
        [("a.rs", NOON - DAY + HOUR), ("b.rs", NOON - DAY + 5 * HOUR), ("c.rs", NOON - HOUR), ("d.rs", NOON + 11 * HOUR), ("e.rs", NOON - DAY - 3 * HOUR)];
    let _work = wrote(&rig.ledger, &files).await;
    let last = |day: &str| code_in(of_day(&rig, day).last().unwrap());
    rig.pass(4 * HOUR).await;
    assert_eq!(last("2026-03-10"), [4, 4, 24_000, 1600]);

    // A task that starts in the middle ends the round; what was looked at stays, and the rest comes later.
    rig.clock.fetch_add(HOUR, Ordering::Relaxed);
    {
        let mut round = std::pin::pin!(rig.house.tick());
        assert!(futures::poll!(&mut round).is_pending());
        mixdog_rt::uses::task_started("another", None, "another");
        round.await.unwrap();
        mixdog_rt::uses::task_ended("another", rig.now(), false, false);
    }
    rig.pass(2 * HOUR).await;
    assert_eq!(last("2026-03-10"), [6, 6, 36_000, 2400], "it grows");

    // Two cores at once, over midnight.
    let (second, _ledger) = core(&rig.dir.path().join("ledger.sqlite"), rig.server.clone(), "http://stats", "", &rig.clock);
    for _ in 0..24 * 6 {
        rig.clock.fetch_add(10 * MINUTE, Ordering::Relaxed);
        let round = async |house: &House| {
            house.tell().await.unwrap();
            house.tick().await.unwrap();
        };
        tokio::join!(round(&rig.house), round(&second));
    }
    assert_eq!((last("2026-03-10"), last("2026-03-11")), ([6, 6, 36_000, 2400], [2, 2, 12_000, 800]));
    rig.pass(12 * HOUR).await;
    assert_eq!(last("2026-03-11"), [4, 4, 24_000, 1600]);
    assert!(rig.stored("share:code:").is_empty() && rig.stored("share:spent:").is_empty(), "nothing needs them any more");
}

/// All a report says but its number.
fn unnumbered(mut body: Value) -> Value {
    body["rev"] = Value::Null;
    body
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_measure_tells_the_closed_days_anew_in_full_and_once() {
    let rig = Rig::new("http://stats");
    *ACCOUNTS.lock().unwrap() = vec![("account-1", "anthropic-oauth", "Max", 80)];
    rig.join().await;
    let _work = wrote(&rig.ledger, &[("a.rs", NOON - DAY + HOUR), ("b.rs", NOON - HOUR)]).await;
    for (id, turn) in [("a", "turn-1"), ("b", "turn-1"), ("c", "turn-1"), ("d", "turn-1")] {
        mixdog_rt::uses::note("office");
        rig.request(id).await;
        put(&rig, &format!("share:row:{:015}:end:{turn}", rig.now()), &end(turn, 7000.0));
        let cycle = counted(|row| (row.role, row.turn, row.checkpoint) = ("cycle1-agent".to_owned(), "cycle".to_owned(), String::new()));
        put(&rig, &format!("share:row:{:015}:cycle", rig.now()), &cycle);
        put(&rig, &format!("share:row:{:015}:end:cycle", rig.now()), &Counted { tools: false, ..end("cycle", 3000.0) });
        rig.pass(DAY).await;
    }
    rig.pass(6 * HOUR).await;
    let days = ["2026-03-10", "2026-03-11", "2026-03-12", "2026-03-13"];
    let told = days.map(|day| unnumbered(of_day(&rig, day).pop().unwrap()));
    assert!(told.iter().all(|body| body["models"][0]["taskMs"] == 7000 && body["extensions"][1]["id"] == "office" && accounts_in(body)[0].2 == 80), "{told:?}");
    // Of the rows of the build before, whose reports left them out.
    let maintained = |body: &Value| ["role", "requests", "taskTokens", "taskMs"].map(|key| body["models"][1][key].clone());
    assert!(told.iter().all(|body| maintained(body) == [json!("maintainer"), json!(1), json!(1000), json!(3000)]), "{told:?}");
    assert_eq!([&told[0], &told[1], &told[2]].map(code_in), [[2, 2, 30_000, 2000], [2, 2, 30_000, 2000], [0; 4]]);
    let count = || days.map(|day| of_day(&rig, day).len());
    let before = count();
    let core = || core(&rig.dir.path().join("ledger.sqlite"), rig.server.clone(), "http://stats", "", &rig.clock);

    // Another core with the same way of measuring has nothing to say.
    let (house, _ledger) = core();
    house.tick().await.unwrap();
    house.tell().await.unwrap();
    assert_eq!(count(), before);

    // After an update, one day of which an earlier build had deleted the rows. The accounts have moved on.
    told_measuring_otherwise(&rig);
    let conn = Connection::open(rig.dir.path().join("ledger.sqlite")).unwrap();
    conn.execute("DELETE FROM metadata WHERE key>='share:row:' AND key<?1", [format!("share:row:{:015}", NOON + 12 * HOUR)]).unwrap();
    *ACCOUNTS.lock().unwrap() = vec![("account-1", "anthropic-oauth", "Max", 7)];
    // The first core of it ends after one day; the person leaves, and joins again; the server is away for the first try.
    let (first, _ledger) = core();
    rig.server.refusals.lock().unwrap().push_back(503);
    first.overdue().await.unwrap();
    assert_eq!(rig.stored("share:out:").len(), 1);
    drop(first);
    rig.house.set_sharing(false).await.unwrap();
    rig.house.set_sharing(true).await.unwrap();
    let (one, _one) = core();
    let (two, _two) = core();
    for _ in 0..12 * 6 {
        rig.clock.fetch_add(10 * MINUTE, Ordering::Relaxed);
        let round = async |house: &House| {
            house.tick().await.unwrap();
            house.tell().await.unwrap();
        };
        tokio::join!(round(&one), round(&two));
    }
    let anew = count();
    assert_eq!(anew[0], before[0], "not told thinner than it was");
    assert!(anew.iter().zip(before).skip(1).all(|(anew, before)| *anew > before), "{anew:?} {before:?}");
    assert_eq!(days.map(|day| unnumbered(of_day(&rig, day).pop().unwrap())), told, "no less than before");
    rig.pass(DAY).await;
    assert_eq!(count(), anew, "once");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_day_told_without_a_plan_is_told_anew_once_the_plan_is_learned() {
    let rig = Rig::new("http://stats");
    let signed_in = |plans: [&'static str; 2]| {
        *ACCOUNTS.lock().unwrap() = vec![("account-1", "anthropic-oauth", plans[0], 80), ("account-2", "anthropic-oauth", plans[1], 5)];
    };
    signed_in(["", "Max"]);
    ACCOUNTS.lock().unwrap().push(("account-3", "grok-oauth", "", 9));
    rig.join().await;
    rig.request("a").await;
    rig.pass(DAY + 7 * HOUR).await;
    let day = "2026-03-10";
    let last = || of_day(&rig, day).pop().unwrap();
    let rows = |plan: &'static str| {
        let mut rows = vec![("anthropic", plan, 80), ("anthropic", "max", 5), ("xai", "", 9)];
        rows.sort_unstable();
        rows
    };
    assert_eq!(accounts_in(&last()), rows(""));
    let told = of_day(&rig, day).len();

    // The update tells the day at once, and no more while nothing is learned. One account is gone, another has a new plan.
    told_measuring_otherwise(&rig);
    signed_in(["", "Ultra"]);
    rig.pass(3 * HOUR).await;
    assert_eq!((of_day(&rig, day).len(), accounts_in(&last())), (told + 1, rows("")));
    signed_in(["Pro", "Ultra"]);
    rig.pass(3 * HOUR).await;
    assert_eq!((of_day(&rig, day).len(), accounts_in(&last())), (told + 2, rows("pro")));

    // Known before the day is told anew, it is told with it.
    told_measuring_otherwise(&rig);
    rig.pass(3 * HOUR).await;
    assert_eq!((of_day(&rig, day).len(), accounts_in(&last())), (told + 3, rows("pro")));
}

#[tokio::test]
async fn a_day_without_use_is_told_once_while_the_pc_is_on_and_not_at_all_while_it_is_off() {
    let rig = Rig::new("http://stats");
    *ACCOUNTS.lock().unwrap() = vec![("account-1", "anthropic-oauth", "Max", 80)];
    rig.join().await;
    rig.request("a").await;
    rig.pass(11 * HOUR + 50 * MINUTE).await;
    let told = |day: &str| of_day(&rig, day);
    assert!(told("2026-03-11").is_empty());

    // It stays on over two days without use, with a request in the evening of the second.
    let read = PLANS_READ.load(Ordering::Relaxed);
    rig.pass(DAY + 80 * MINUTE).await;
    let idle = told("2026-03-11");
    assert_eq!(idle.len(), 1, "{idle:?}");
    assert_eq!((accounts_in(&idle[0]), &idle[0]["models"], &idle[0]["extensions"]), (vec![("anthropic", "max", 80)], &json!([]), &Value::Null));
    let first = told("2026-03-12");
    assert_eq!(first.len(), 1, "within an hour of the day");
    assert!(PLANS_READ.load(Ordering::Relaxed) - read <= 3, "once a day, and for the day that closed with use");
    rig.pass(18 * HOUR).await;
    assert_eq!([told("2026-03-11").len(), told("2026-03-12").len()], [1, 1], "closed without another");
    rig.request("b").await;
    rig.pass(HOUR).await;
    let used = told("2026-03-12");
    assert_eq!((used.len(), requests(&used[1]), &used[1]["extensions"][0]["id"]), (2, 1, &json!("git")));

    // Off for a day, and turned on in the middle of the next.
    rig.clock.fetch_add(2 * DAY - 6 * HOUR, Ordering::Relaxed);
    rig.pass(20 * MINUTE).await;
    assert_eq!([told("2026-03-13").len(), told("2026-03-14").len()], [0, 1]);
}

#[tokio::test]
async fn a_day_before_the_consent_tells_how_long_its_tasks_took() {
    let rig = Rig::new("http://stats");
    let yesterday = NOON - DAY;
    let [first, second, asked, over] = [0, 1, 2, 3].map(|hours| yesterday + hours * HOUR);
    // How long the third was at work without its waits is not known. The last came to its end on the day of joining.
    worked_until(&[
        (first, Some((first + 9 * MINUTE, 28_000))),
        (second, Some((second + 9 * MINUTE, 40_000))),
        (asked, None),
        (over, Some((NOON - HOUR, 90_000_000))),
    ]);
    for (id, at) in [("a", first), ("b", second), ("c", asked), ("d", over)] {
        rig.record(record(id, at + MINUTE)).await;
    }
    rig.join_telling().await;
    rig.pass(DAY + 6 * HOUR).await;
    let time = |day: &str| of_day(&rig, day).pop().unwrap()["models"].as_array().unwrap().iter().map(|row| row["taskMs"].clone()).collect::<Vec<_>>();
    assert_eq!(time("2026-03-09"), [json!(34_000)]);
    // An update that measures another way leaves it: what it was made of may be gone.
    told_measuring_otherwise(&rig);
    rig.pass(2 * HOUR).await;
    assert_eq!(of_day(&rig, "2026-03-09").len(), 1);
}

#[tokio::test]
async fn a_turn_that_goes_on_with_a_task_is_part_of_it_and_talk_without_a_tool_is_none_on_any_day_the_server_takes() {
    let rig = Rig::new("http://stats");
    let days = [("2026-02-18", NOON - 20 * DAY), ("2026-03-09", NOON - DAY)];
    let mut turns = Vec::new();
    for (day, at) in days {
        let sent = Some(["anthropic-oauth", "claude-opus-4-5", "xhigh"].map(str::to_owned).into());
        let turn = |name: &str, of: Option<&str>, after: i64, ms: i64, tools: bool| Began {
            at: at + after,
            turn: format!("{name} {day}"),
            of: of.map(|of| format!("{of} {day}")),
            sent: sent.clone(),
            ended: Some(TurnWorked { at: at + after + 5 * MINUTE, ms: Some(ms), tools }),
            used: Vec::new(),
        };
        turns.extend([turn("task", None, 0, 20_000, true), turn("report", Some("task"), 10 * MINUTE, 10_000, false), turn("talk", None, HOUR, 3000, false)]);
        for after in [0, 10 * MINUTE, HOUR] {
            rig.record(record(&format!("{day} {after}"), at + after + MINUTE)).await;
        }
    }
    *PASTS.lock().unwrap() = vec![(format!("{PRIVATE}-session"), Past { role: "lead".to_owned(), source: "lead".to_owned(), turns, others: Vec::new() })];
    rig.join_telling().await;
    rig.pass(HOUR).await;
    for (day, _) in days {
        let told = of_day(&rig, day);
        let row = &told[0]["models"][0];
        assert_eq!((told.len(), &row["requests"], &row["taskTokens"], &row["taskMs"]), (1, &json!(2), &json!(2000), &json!(30_000)), "{told:?}");
    }
}

#[tokio::test]
async fn a_report_that_failed_before_leaving_is_told_again() {
    let rig = Rig::new("http://stats");
    worked(&[NOON - 2 * DAY]);
    rig.record(record("before", NOON - DAY)).await;
    rig.join_telling().await;
    rig.server.refusals.lock().unwrap().push_back(503);
    rig.house.tick().await.unwrap();
    assert!(!rig.stored("share:ctl:retry").is_empty());
    rig.house.set_sharing(false).await.unwrap();
    rig.pass(10 * MINUTE).await;
    rig.join_telling().await;
    assert_eq!(rig.reports().iter().map(|(day, _)| day.as_str()).collect::<Vec<_>>(), ["2026-03-10", "2026-03-09", "2026-03-09", "2026-03-10"]);
}

#[tokio::test]
async fn leaving_sends_nothing_more_and_joining_again_goes_on_with_the_ticket() {
    let rig = Rig::new("http://stats");
    worked(&[NOON - 2 * DAY]);
    rig.record(record("before", NOON - DAY)).await;
    rig.join_telling().await;
    rig.house.tick().await.unwrap();
    assert_eq!(rig.reports().iter().map(|(day, _)| day.as_str()).collect::<Vec<_>>(), ["2026-03-10", "2026-03-09"]);
    rig.request("a").await;
    rig.clock.fetch_add(12 * HOUR + 10 * MINUTE, Ordering::Relaxed);
    rig.house.tick().await.unwrap();
    rig.request("b").await;
    let end_of = |turn: &str, at: i64| (format!("share:row:{at:015}:end:{turn}"), end(turn, 9000.0));
    let (key, ended) = end_of("turn-1", rig.now());
    put(&rig, &key, &ended);
    assert_eq!((rig.stored("share:out:").len(), rig.stored("share:row:").len()), (1, 3), "one waits, one is to come");
    let waits = rig.house.preview().await.unwrap().unwrap();
    let asked = rig.server.seen.lock().unwrap().len();
    assert_eq!(rig.house.set_sharing(false).await.unwrap().since, None);
    rig.request("c").await;
    assert_eq!((rig.stored("share:out:").len(), rig.stored("share:row:").len()), (1, 3), "kept, and nothing more is counted");
    assert!(rig.stored("share:ctl:state").is_empty());
    rig.pass(DAY).await;
    assert_eq!(rig.house.preview().await.unwrap(), None);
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
    rig.house.tick().await.unwrap();
    let expected = days(&[("2026-03-10", 1), ("2026-03-12", 0), ("2026-03-11", 2)]);
    assert_eq!(told_since(2), (vec!["Bearer ticket-1.secret".to_owned()], expected));
    assert_eq!(rig.server.seen("POST").len(), 1);
    // The one that waited says what it would have said.
    let (told, mut waits) = (rig.reports(), serde_json::from_str::<Value>(&waits.body).unwrap());
    waits["rev"] = told[2].1["rev"].clone();
    assert_eq!(waits, told[2].1);

    // The server does not know the kept ticket any more: under the new one all of it is told.
    rig.house.set_sharing(false).await.unwrap();
    rig.server.refusals.lock().unwrap().push_back(401);
    rig.house.set_sharing(true).await.unwrap();
    while rig.house.open_rest.load(Ordering::Relaxed) != rig.now() {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    assert_eq!(told_since(5).1, days(&[("2026-03-12", 0)]), "refused");
    rig.minutes(1).await;
    rig.house.tick().await.unwrap();
    let expected = days(&[("2026-03-12", 0), ("2026-03-10", 1), ("2026-03-11", 2), ("2026-03-09", 1)]);
    assert_eq!(told_since(6), (vec!["Bearer ticket-2.secret".to_owned()], expected));
    assert_eq!(rig.server.seen("POST").len(), 2);

    // On the day of leaving itself, too.
    let mut own = record("own", rig.now());
    (own.provider, own.model) = (format!("{PRIVATE}-endpoint"), "gpt-5.5".to_owned());
    own.share.as_mut().unwrap().turn = "turn-2".to_owned();
    rig.record(own).await;
    rig.request("d").await;
    for turn in ["turn-1", "turn-2"] {
        let (key, ended) = end_of(turn, rig.now());
        put(&rig, &key, &ended);
    }
    rig.minutes(61).await;
    let last = |rig: &Rig| rig.reports().pop().unwrap().1;
    let before = last(&rig);
    assert!(requests(&before) == 2 && before["models"].as_array().unwrap().iter().all(|row| row["taskMs"] == 9000), "{before}");
    for n in 1..=2 {
        rig.house.set_sharing(false).await.unwrap();
        rig.request(&format!("meanwhile {n}")).await;
        rig.clock.fetch_add(MINUTE, Ordering::Relaxed);
        rig.join_telling().await;
        let after = last(&rig);
        assert_eq!(requests(&after), 2 + n);
        let rows = after["models"].as_array().unwrap();
        assert!(before["models"].as_array().unwrap().iter().all(|row| rows.contains(row)), "{before} {after}");
    }

    // What is kept goes as its day can be told no more.
    let today = rig.now().div_euclid(DAY);
    put(&rig, &format!("share:code:{today:07}:a"), &json!({}));
    put(&rig, &format!("share:spent:{today:07}"), &json!({}));
    rig.house.set_sharing(false).await.unwrap();
    let kept = || ["share:row:", "share:code:", "share:spent:"].map(|prefix| rig.stored(prefix).len());
    for (days, left) in [(7, [6, 1, 1]), (1, [0, 0, 0])] {
        rig.clock.fetch_add(days * DAY, Ordering::Relaxed);
        rig.house.tick().await.unwrap();
        assert_eq!(kept(), left);
    }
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
            let row = format!("share:row:{NOON:015}:a");
            conn.execute("INSERT INTO metadata VALUES (?1,'{}')", [&row])?;
            share::leave(conn)?;
            share::issued(conn, late, Some(NOON - 13 * HOUR), NOON)?;
            let left = share::control(conn)?.state;
            share::join(conn, "second", NOON)?;
            share::issued(conn, another, Some(NOON), NOON)?;
            let second = share::control(conn)?.state.unwrap();
            assert!(share::any_since(conn, NOON)?, "counted without a ticket, kept as well");
            // Beside a ticket that came late, nothing says up to where the code was noted.
            share::leave(conn)?;
            conn.execute("DELETE FROM metadata WHERE key=?1", [&row])?;
            let kept = json!({ "ticket": { "id": "old", "secret": "secret" }, "skew": 0, "closed": [7] }).to_string();
            conn.execute("UPDATE metadata SET value=?1 WHERE key='share:ctl:kept'", [kept])?;
            share::join(conn, "third", NOON)?;
            Ok((left, second, share::control(conn)?.state.unwrap()))
        })
        .await
        .unwrap();
    assert_eq!((seen.0, seen.1.ticket, seen.1.skew), (None, Some(ticket("late")), -13 * HOUR));
    assert_eq!((seen.2.ticket, seen.2.closed, seen.2.noted), (Some(ticket("old")), BTreeSet::from([7]), NOON));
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
    assert!(rig.house.figures(&WEEK, false).await.unwrap().unreachable);
    assert!(models().await.is_empty());
    let file =
        rig.publish(&json!({ "kind": "mixdog-stats", "period": 7, "newModels": [{ "model": "claude-99-sample", "maker": "anthropic", "day": "2026-03-09" }] }));
    *rig.server.file.lock().unwrap() = Some(file);
    rig.house.figures(&WEEK, false).await.unwrap();
    assert_eq!(models().await, ["claude-99-sample"]);

    catalogue::learn(["C:\\kimcorp\\plans", "kim corp", "kim@corp", "", &"a".repeat(101)].into_iter());
    let known = |name: &str| ["vertex-ai", "grok-oauth"].into_iter().find_map(|provider| catalogue::model(provider, name));
    assert_eq!(known("C:\\kimcorp\\plans").or(known("kim corp")).or(known("kim@corp")), None);
    assert_eq!(known("claude-99-sample"), None, "gone from the list");
    let served = |provider: &str, asked: &str| catalogue::is_model(provider, "grok-4.7-build-fast", asked);
    assert_eq!(
        [served("grok-oauth", "grok-4-7"), served("grok-oauth", "grok-4-7-build-fast"), served("grok-oauth", "grok-4-6"), served("xai", "grok-4-7")],
        [true, true, false, false]
    );
}

#[tokio::test]
async fn figures_with_another_signature_are_not_shown() {
    let rig = Rig::new("http://stats");
    let file = rig.publish(&json!({ "kind": "mixdog-stats", "period": 7, "share": 12 }));
    let (key, other) = (URL_SAFE_NO_PAD.encode(rig.signer.public_key().as_ref()), URL_SAFE_NO_PAD.encode([1; 32]));
    let opens = |keys: &[&String]| super::published::open(&file, &keys.iter().map(ToString::to_string).collect::<Vec<_>>(), &WEEK).is_some();
    assert_eq!([opens(&[&key]), opens(&[&key, &other]), opens(&[&other, &key]), opens(&[&other]), opens(&[])], [true, true, true, false, false]);

    let of_a_day = rig.publish(&json!({ "kind": "mixdog-stats", "period": 1, "to": "2026-03-09" }));
    let days = [Page::day("2026-03-09"), Page::day("2026-03-08"), Page::day("../7"), Page::day("2026-3-9")];
    let told = days.map(|page| page.map(|page| super::published::open(&of_a_day, std::slice::from_ref(&key), &page).is_some()));
    assert_eq!(told, [Some(true), Some(false), None, None]);
}

#[tokio::test]
async fn a_range_of_days_is_asked_for_some_at_a_time_and_held_however_old_it_is() {
    let rig = Rig::new("http://stats");
    let pages: Vec<Page> = (0..90).map(|back| day_before(40 + back)).collect();
    *rig.server.days.lock().unwrap() = pages.iter().map(|page| (format!("{}.json", page.name()), file_of(&rig, page))).collect();
    for held in [false, true] {
        let all = futures::future::join_all(pages.iter().map(|page| rig.house.figures(page, held)));
        let told = mixdog_rt::time::timeout(std::time::Duration::from_secs(20), all).await.expect("as many as may be are under way");
        assert!(told.into_iter().all(|figures| figures.is_ok_and(|figures| figures.figures.is_some() && !figures.unreachable)));
        assert_eq!((rig.server.seen("GET").len(), *rig.server.under_way.lock().unwrap()), (90, (0, AT_ONCE)));
    }
    // The same file is asked for once, whoever waits for it.
    tokio::join!(rig.house.figures(&WEEK, false), rig.house.figures(&WEEK, false)).0.unwrap();
    assert_eq!(rig.server.seen("GET").len(), 91);
}

/// The page of the day so many days before that of `NOON`.
fn day_before(back: i64) -> Page {
    Page::day(&chrono::DateTime::from_timestamp_millis(NOON - back * DAY).unwrap().format("%Y-%m-%d").to_string()).unwrap()
}

fn file_of(rig: &Rig, page: &Page) -> String {
    rig.publish(&json!({ "kind": "mixdog-stats", "period": 1, "to": page.name() }))
}

/// Whether there are figures of `page`, whether the server was out of reach, and the requests it took, each by whether it had a tag.
async fn asked_for(rig: &Rig, page: &Page) -> (bool, bool, Vec<bool>) {
    rig.clock.fetch_add(MINUTE, Ordering::Relaxed);
    let before = rig.server.seen("GET").len();
    let told = rig.house.figures(page, false).await.unwrap();
    let seen = rig.server.seen("GET").split_off(before);
    (told.figures.is_some(), told.unreachable, seen.iter().map(|request| Fake::header(request, "if-none-match").is_some()).collect())
}

#[tokio::test]
async fn a_day_that_changes_no_more_is_told_from_here_once_the_server_said_so() {
    let rig = Rig::new("http://stats");
    let publish = |page: &Page| *rig.server.file.lock().unwrap() = Some(file_of(&rig, page));
    let (settled, last) = (day_before(31), day_before(30));
    publish(&settled);
    assert_eq!(asked_for(&rig, &settled).await, (true, false, vec![false]));
    let stored = rig.stored("share:");
    assert_eq!(asked_for(&rig, &settled).await, (true, false, vec![]));
    rig.server.away.store(true, Ordering::Relaxed);
    rig.clock.fetch_add(DAY, Ordering::Relaxed);
    assert_eq!(asked_for(&rig, &settled).await, (true, false, vec![]));
    assert_eq!(rig.stored("share:"), stored);

    // A report for this one is still taken: by the server's clock, whatever this PC's says.
    rig.server.ahead.store(-DAY, Ordering::Relaxed);
    rig.server.away.store(false, Ordering::Relaxed);
    publish(&last);
    assert_eq!(asked_for(&rig, &last).await, (true, false, vec![false]));
    assert_eq!(asked_for(&rig, &last).await, (true, false, vec![true]));
    rig.server.away.store(true, Ordering::Relaxed);
    assert_eq!(asked_for(&rig, &last).await, (true, true, vec![true]));
    // It may have changed until the day was over, so it is asked for once more.
    rig.server.away.store(false, Ordering::Relaxed);
    rig.server.ahead.store(0, Ordering::Relaxed);
    assert_eq!(asked_for(&rig, &last).await, (true, false, vec![true]));
    assert_eq!(asked_for(&rig, &last).await, (true, false, vec![]));
}

#[tokio::test]
async fn a_day_that_will_never_have_a_file_is_asked_for_until_the_server_said_so() {
    let rig = Rig::new("http://stats");
    let (settled, last) = (day_before(31), day_before(30));
    rig.server.away.store(true, Ordering::Relaxed);
    assert_eq!(asked_for(&rig, &settled).await, (false, true, vec![false]));
    rig.server.away.store(false, Ordering::Relaxed);
    assert_eq!(asked_for(&rig, &settled).await, (false, false, vec![false]));
    for _ in 0..2 {
        assert_eq!(asked_for(&rig, &last).await, (false, false, vec![false]));
    }
    let stored = rig.stored("share:");
    rig.server.away.store(true, Ordering::Relaxed);
    assert_eq!(asked_for(&rig, &settled).await, (false, false, vec![]));
    assert_eq!(rig.stored("share:"), stored);
}

#[tokio::test]
async fn a_task_with_a_request_at_a_paid_speed_tells_no_worth_and_neither_does_its_code() {
    let rig = Rig::new("http://stats");
    let over = |at: i64| (at, Some((at + 30 * MINUTE, 9000)));
    worked_until(&[over(NOON - DAY), over(NOON - DAY + HOUR)]);
    // Two tasks a day: one with a request at standard speed and one at a paid speed, and one at standard speed.
    let sent = |name: &str, at: i64, turn: &str, paid: bool| {
        let mut row = record(name, at);
        row.rates = paid.then(|| json!({ "sentSpeedTier": "priority" }).to_string());
        row.cost_usd = Some(if paid { 0.4 } else { 0.1 });
        row.share.as_mut().unwrap().turn = turn.to_owned();
        row
    };
    for (name, at, paid) in [("a", 0, false), ("b", MINUTE, true), ("c", HOUR, false)] {
        rig.record(sent(name, NOON - DAY + at, "", paid)).await;
    }
    rig.join_telling().await;
    rig.house.tick().await.unwrap();
    for (name, turn, paid) in [("d", "turn-1", true), ("e", "turn-1", false), ("f", "turn-2", false)] {
        rig.record(sent(name, NOON, turn, paid)).await;
    }
    for turn in ["turn-1", "turn-2"] {
        put(&rig, &format!("share:row:{NOON:015}:end:{turn}"), &end(turn, 9000.0));
    }
    let (_, before) = rig.reports().into_iter().find(|(day, _)| day == "2026-03-09").unwrap();
    let live: Value = serde_json::from_str(&rig.house.preview().await.unwrap().unwrap().body).unwrap();
    for body in [before, live] {
        let row = &body["models"][0];
        assert_eq!((&row["requests"], &row["taskTokens"], &row["taskUsd"]), (&json!(3), &json!(1500), &json!(0.1)), "{body}");
    }

    let conn = Connection::open(rig.dir.path().join("ledger.sqlite")).unwrap();
    let state = share::control(&conn).unwrap().state.unwrap();
    let mut tally = Tally::default();
    share::counted(&conn, &state, NOON.div_euclid(DAY), |_, row| tally.add(row)).unwrap();
    let tasks = tally.spent(&["turn-1", "turn-2"].map(str::to_owned).into());
    let file = |turn: &str, path: &str| Standing { turn: turn.to_owned(), path: path.to_owned(), written: 4, kept: 4, of: 0, measure: MEASURE };
    let rows = code_rows(&[file("turn-1", "a.rs"), file("turn-2", "b.py")], &tasks);
    let mut rows: Vec<_> = rows.into_iter().map(|row| (row.tokens, row.ms, row.usd)).collect();
    rows.sort_by_key(|(tokens, ..)| *tokens);
    assert_eq!(rows, [(Some(1000), Some(9000), Some(0.1)), (Some(2000), Some(9000), None)]);
}

#[test]
fn a_day_of_uses_alone_tells_of_them_and_of_no_request() {
    let mut tally = Tally::default();
    tally.add(Counted { used: vec!["git".to_owned(), "notion".to_owned()], ..Counted::default() });
    assert!(!tally.is_empty() && !tally.has_ended());
    let body = serde_json::to_value(tally.report(Some(&Setup::default()), Vec::new(), Vec::new())).unwrap();
    let used = |id: &str| json!([{ "id": id, "used": true }]);
    assert_eq!((&body["extensions"], &body["connectors"]), (&used("git"), &used("notion")));
    assert_eq!((&body["models"], &body["providers"]), (&json!([]), &json!([])));
}

#[test]
fn an_exploration_that_ended_is_no_task_the_person_gave() {
    let mut tally = Tally::default();
    tally.add(counted(|row| row.role = "explore".to_owned()));
    tally.add(end("turn-1", 9000.0));
    assert!(!tally.has_ended());
    tally.add(counted(|row| row.turn = "turn-2".to_owned()));
    assert!(tally.has_ended());
}

#[test]
fn a_task_over_midnight_is_told_once_of_the_day_it_was_asked_on_with_all_it_took() {
    let midnight = NOON + 12 * HOUR;
    let figures = |tally: Tally| {
        let body = serde_json::to_value(tally.report(None, Vec::new(), Vec::new())).unwrap();
        ["requests", "taskTokens", "taskMs"].map(|key| body["models"][0][key].as_i64())
    };
    // The requests answered on the day it was asked on, and on the day it ended on; each day has another request as well.
    for (asked, requests, tokens) in [(HOUR, [1, 1], Some(2000)), (HOUR, [1, 0], Some(1000)), (MINUTE, [0, 1], Some(1000)), (25 * HOUR, [0, 1], None)] {
        let task = turn_at(midnight - asked);
        let [mut before, mut day] = requests.map(|requests| {
            let mut tally = Tally::default();
            tally.add(counted(|row| row.turn = String::new()));
            (0..requests).for_each(|_| tally.add(counted(|row| task.clone_into(&mut row.turn))));
            tally
        });
        day.add(end(&task, 7000.0));
        assert!(day.goes_on(midnight) && !before.goes_on(midnight - DAY));
        assert_eq!(before.goes_over(&day, midnight), tokens.is_some());
        let after = day.clone();
        day.go_on(&before, midnight);
        before.go_over(&after, midnight);
        let told = [[Some(1 + requests[0]), tokens, tokens.map(|_| 7000)], [Some(1 + requests[1]), None, None]];
        assert_eq!([figures(before), figures(day)], told, "{requests:?}");
    }
}

#[test]
fn a_task_whose_effort_changed_tells_of_its_model_and_of_no_effort() {
    let sent = |turn: &str, effort: &str, auto: bool| counted(|row| (row.turn, row.effort, row.auto) = (turn.to_owned(), effort.to_owned(), auto));
    let mut tally = Tally::default();
    for (turn, effort, auto) in [("adjusted", "high", true), ("adjusted", "low", true), ("adjusted", "low", true), ("fixed", "high", false)] {
        tally.add(sent(turn, effort, auto));
    }
    // One was changed by hand, and one was talk.
    for (turn, effort, auto) in [("by hand", "high", false), ("by hand", "low", false), ("talk", "high", true), ("talk", "low", true)] {
        tally.add(sent(turn, effort, auto));
    }
    for turn in ["adjusted", "fixed", "by hand", "other model"] {
        tally.add(end(turn, 9000.0));
    }
    tally.add(Counted { tools: false, ..end("talk", 9000.0) });
    tally.add(sent("other model", "high", false));
    tally.add(Counted { provider: "openai-oauth".to_owned(), model: "gpt-5.5".to_owned(), ..sent("other model", "high", false) });

    let tasks = tally.spent(&["adjusted", "fixed", "by hand", "other model"].map(str::to_owned).into());
    let took: Vec<_> = tasks.iter().map(|(turn, spent)| (turn.as_str(), spent.auto, spent.tokens, spent.ms)).collect();
    assert_eq!(
        took,
        [("adjusted", true, Some(3000.0), Some(9000.0)), ("by hand", true, Some(2000.0), Some(9000.0)), ("fixed", false, Some(1000.0), Some(9000.0))]
    );
    let body = serde_json::to_value(tally.report(None, Vec::new(), Vec::new())).unwrap();
    let row = |model: &str, effort: &str, auto: bool| {
        let is = |row: &&Value| row["model"] == model && row["effort"] == effort && row["auto"].as_bool().unwrap_or_default() == auto;
        let row = body["models"].as_array().unwrap().iter().find(is).unwrap();
        ["requests", "taskTokens", "taskMs"].map(|key| row[key].as_i64())
    };
    let opus = "claude-opus-4-5";
    assert_eq!([row(opus, "high", true), row(opus, "low", true)], [[Some(1), None, None], [Some(2), Some(2500), Some(9000)]]);
    assert_eq!([row(opus, "high", false), row(opus, "low", false)], [[Some(3), Some(1000), Some(9000)], [Some(1), None, None]]);
    assert_eq!(row("gpt-5.5", "high", false), [Some(1), None, None]);
}

#[tokio::test]
async fn a_task_that_goes_on_after_midnight_is_told_whole_of_the_day_it_was_asked_on() {
    let rig = Rig::new("http://stats");
    rig.join().await;
    let midnight = NOON + 12 * HOUR;
    let (task, part) = (turn_at(midnight - HOUR), turn_at(midnight + 5 * MINUTE));
    put(&rig, &format!("share:row:{:015}:a", midnight - HOUR), &counted(|row| task.clone_into(&mut row.turn)));
    put(&rig, &format!("share:row:{:015}:end:{task}", midnight - 30 * MINUTE), &end(&task, 7000.0));
    rig.pass(12 * HOUR + 20 * MINUTE).await;
    // The day it was asked on is closed.
    put(&rig, &format!("share:row:{:015}:b", rig.now()), &counted(|row| (row.turn, row.part) = (task.clone(), part.clone())));
    let (id, over) = Counted::end(task, part, Some(3000.0), false);
    put(&rig, &format!("share:row:{:015}:{id}", rig.now()), &over);
    rig.pass(DAY + 8 * HOUR).await;
    let row = |day: &str| ["requests", "taskTokens", "taskMs"].map(|key| of_day(&rig, day).pop().unwrap()["models"][0][key].as_i64());
    assert_eq!([row("2026-03-10"), row("2026-03-11")], [[Some(1), Some(2000), Some(10_000)], [Some(1), None, None]]);
    let told = of_day(&rig, "2026-03-10").len();
    rig.pass(DAY).await;
    assert_eq!(of_day(&rig, "2026-03-10").len(), told, "once more, and no more");
}

#[tokio::test]
async fn what_ended_or_was_used_late_on_a_day_is_noted_before_the_day_is_closed() {
    let rig = Rig::new("http://stats");
    rig.join().await;
    put(&rig, &format!("share:row:{NOON:015}:end:turn-1"), &end("turn-1", 7000.0));
    rig.request("a").await;
    rig.pass(11 * HOUR + 50 * MINUTE).await;
    rig.minutes(5).await;
    mixdog_rt::uses::note("office");
    mixdog_rt::uses::task_started("late", None, "late");
    mixdog_rt::uses::task_ended("late", rig.now(), true, true);
    rig.minutes(1).await;
    assert_eq!(rig.stored("share:row:").iter().filter(|row| row.contains(":end:late") || row.contains(":used:office")).count(), 2);
    rig.pass(8 * HOUR).await;
    assert_eq!(of_day(&rig, "2026-03-10").pop().unwrap()["extensions"][1], json!({ "id": "office", "used": true }));
    assert!(of_day(&rig, "2026-03-11").iter().all(|body| body["extensions"].is_null()));
}

#[tokio::test]
async fn a_day_is_closed_with_what_was_told_of_it_though_the_next_one_was_told_of_since() {
    let rig = Rig::new("http://stats");
    *ACCOUNTS.lock().unwrap() = vec![("account-1", "anthropic-oauth", "Max", 80)];
    rig.join().await;
    rig.request("a").await;
    rig.pass(11 * HOUR + 50 * MINUTE).await;
    let before = of_day(&rig, "2026-03-10").pop().unwrap();
    rig.minutes(70).await;
    assert_eq!((of_day(&rig, "2026-03-11").len(), rig.stored("share:day:").len()), (1, 0), "the new day is told of first");

    // The PC goes off, and other accounts sign in before it closes the days.
    *ACCOUNTS.lock().unwrap() = vec![("account-1", "anthropic-oauth", "Max", 80), ("account-2", "openai-oauth", "", 1)];
    SETUP_FAILS.store(true, Ordering::Relaxed);
    rig.clock.fetch_add(DAY, Ordering::Relaxed);
    rig.house.tick().await.unwrap();
    rig.pass(7 * HOUR).await;
    let closed = of_day(&rig, "2026-03-10").pop().unwrap();
    assert!(closed["rev"].as_u64() > before["rev"].as_u64());
    assert_eq!(unnumbered(closed), unnumbered(before));
    assert_eq!(of_day(&rig, "2026-03-11").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_day_without_use_tells_nothing_of_the_add_ons_when_it_closes_with_code() {
    for otherwise in [false, true] {
        let rig = Rig::new("http://stats");
        rig.join().await;
        rig.request("a").await;
        let _work = wrote(&rig.ledger, &[("a.rs", NOON + HOUR)]).await;
        rig.pass(13 * HOUR).await;
        if otherwise {
            told_measuring_otherwise(&rig);
        }
        rig.pass(DAY + 7 * HOUR).await;
        let told = of_day(&rig, "2026-03-11");
        assert_eq!(code_in(told.last().unwrap())[..2], [2, 2]);
        assert!(told.iter().all(|body| body["extensions"].is_null() && body["connectors"].is_null()), "{told:?}");
    }
}

/// The name of a turn that began at `at`.
fn turn_at(at: i64) -> String {
    uuid::Builder::from_unix_timestamp_millis(at as u64, &[1; 10]).into_uuid().to_string()
}

#[tokio::test]
async fn code_of_a_task_over_midnight_has_all_the_task_took_unless_it_wrote_on_both_days() {
    let rig = Rig::new("http://stats");
    rig.join().await;
    let midnight = NOON + 12 * HOUR;
    let day = midnight.div_euclid(DAY);
    let (one, both) = (turn_at(midnight - HOUR), turn_at(midnight - 2 * HOUR));
    let written = |turn: &str, last: i64| share::Written {
        turn: turn.to_owned(),
        at: last,
        last,
        of: 1,
        repo: String::new(),
        branch: String::new(),
        base: String::new(),
        top: String::new(),
        path: "a.rs".to_owned(),
        lines: String::new(),
    };
    for turn in [&one, &both] {
        for at in [midnight - HOUR, midnight + HOUR] {
            put(&rig, &format!("share:row:{at:015}:{turn}"), &counted(|row| turn.clone_into(&mut row.turn)));
        }
        put(&rig, &format!("share:row:{:015}:end:{turn}", midnight + HOUR), &end(turn, 7000.0));
        put(&rig, &format!("share:code:{day:07}:{turn}"), &written(turn, midnight + HOUR));
    }
    // What the other wrote before midnight was looked at.
    let standing = Standing { turn: both.clone(), path: "a.rs".to_owned(), written: 1, kept: 1, of: 1, measure: MEASURE };
    put(&rig, &format!("share:looked:{day:07}"), &share::Looked { standing: vec![standing], tasks: Tasks::from([(both.clone(), Spent::default())]) });
    // The day is closed. Its code is looked at 24 hours after it was written, at 37 hours, and what its tasks took goes with that.
    rig.pass(36 * HOUR + 10 * MINUTE).await;
    let spent = rig.stored(&format!("share:spent:{day:07}"));
    let spent: Tasks = serde_json::from_str(spent[0].split_once('=').unwrap().1).unwrap();
    let took = |turn: &str| (spent[turn].tokens, spent[turn].ms, spent[turn].usd);
    assert_eq!([took(&one), took(&both)], [(Some(2000.0), Some(7000.0), Some(0.04)), (Some(1000.0), Some(7000.0), Some(0.02))]);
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
    // One search, served by the model and by its dearer variant.
    for (model, tokens) in [("grok-4.7-build-fast", 600.0), ("grok-4.7", 400.0)] {
        tally.add(counted(|row| {
            (row.role, row.provider, row.model, row.turn) = ("web-search".to_owned(), "grok-oauth".to_owned(), model.to_owned(), own("-search"));
            (row.tokens, row.usd) = (Some(tokens), Some(0.01));
        }));
    }
    tally.add(counted(|row| (row.provider, row.model) = (own("-relay"), "grok-4.7-build-fast".to_owned())));
    tally.add(counted(|row| (row.role, row.turn) = ("cycle1-agent".to_owned(), own("-cycle"))));
    // Of two explorations each is a task; one counted before they were has none.
    for (turn, tokens) in [(own("-explore-1"), 900.0), (own("-explore-2"), 1100.0), (String::new(), 7000.0)] {
        tally.add(counted(|row| (row.role, row.turn, row.tokens) = ("explore".to_owned(), turn, Some(tokens))));
    }
    for turn in ["turn-1".to_owned(), own("-turn"), own("-other"), own("-search"), own("-explore-1"), own("-explore-2")] {
        tally.add(end(&turn, 9000.0));
    }
    // The Maintainer answers without a tool.
    tally.add(Counted { tools: false, ..end(&own("-cycle"), 9000.0) });
    let subscription = |name: &str| catalogue::provider(name);
    assert_eq!(catalogue::tier(subscription("openai-oauth"), &own(" Enterprise")), None);
    let plan = |tier: Id, week_pct: u32| {
        let fable_usd_per_pct = (week_pct == 7).then_some(1.3);
        PlanRow { provider: subscription("anthropic-oauth"), tier, week_pct: Some(week_pct), usd_per_pct: Some(3.1), fable_usd_per_pct }
    };
    let max = id(catalogue::tier(subscription("anthropic-oauth"), "Max"));
    let plans = vec![plan(max, 58), plan(max, 7), plan(catalogue::NO_TIER, 90)];
    let setup = Setup { extensions: BTreeSet::from([id(catalogue::extension("office"))]), connectors: BTreeSet::from([id(catalogue::connector("gmail"))]) };
    let looked = |measure: u32, turn: &str, path: &str, written: u32, kept: u32| {
        let (turn, path) = (turn.to_owned(), format!("{PRIVATE}/{path}"));
        Standing { turn, path, written, kept, of: 0, measure }
    };
    let file = |turn: &str, path: &str, written: u32, kept: u32| looked(MEASURE, turn, path, written, kept);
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
    // Uncommitted lines were told as gone then.
    let before = looked(6, &own("-turn"), "a.rs", 40, 0);
    let code = code_rows(&[file(&own("-turn"), "a.rs", 30, 20), file(&own("-turn"), "a.kimcorp", 10, 0), file(&own("-other"), "b.py", 5, 5), before], &tasks);
    let body: Value = serde_json::from_str(&tally.report(Some(&setup), plans, code).body()).unwrap();
    let run = |role: &str, provider: &str, model: &str, effort: &str| json!({ "role": role, "provider": provider, "model": model, "effort": effort, "requests": 1, "tokS": 50, "ttftMs": 700, "taskTokens": 1000, "taskUsd": 0.02, "taskMs": 9000 });
    let mut search = run("web-search", "xai", "grok-4.7", "high");
    search["requests"] = json!(2);
    let mut explore = run("explore", "anthropic", "claude-opus-4-5", "high");
    explore["requests"] = json!(3);
    let expected = json!({
        "v": 1,
        "measure": 7,
        "models": [
            run("lead", "anthropic", "claude-opus-4-5", "high"),
            run("lead", "api", "gpt-5.5", "high"),
            run("reviewer", "openai", "gpt-5.5", "none"),
            search,
            explore,
            run("maintainer", "anthropic", "claude-opus-4-5", "high"),
        ],
        "code": [
            { "role": "worker", "provider": "anthropic", "model": "claude-opus-4-5", "effort": "high", "auto": true, "lang": "rust", "written": 30, "kept": 20, "usd": 0.75, "ms": 6000 },
            { "role": "worker", "provider": "anthropic", "model": "claude-opus-4-5", "effort": "high", "auto": true, "lang": "other", "written": 10, "kept": 0, "usd": 0.25, "ms": 2000 },
        ],
        "plans": [
            { "provider": "anthropic", "tier": "", "weekPct": 90, "usdPerPct": 3.1 },
            { "provider": "anthropic", "tier": "max", "weekPct": 7, "usdPerPct": 3.1, "fableUsdPerPct": 1.3 },
            { "provider": "anthropic", "tier": "max", "weekPct": 58, "usdPerPct": 3.1 },
        ],
        "providers": ["anthropic", "api", "local", "openai", "xai"],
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
        let figures = house.figures(&Page::of_period(period).unwrap(), false).await.unwrap();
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
    let _work = wrote(&ledger, &[("a.rs", NOON - HOUR)]).await;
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
