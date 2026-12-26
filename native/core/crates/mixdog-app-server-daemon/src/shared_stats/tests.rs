#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "fixture I/O")]

use std::collections::BTreeSet;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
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
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::TransportFault;
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_ledger::append::UsageRecord;
use mixdog_ledger::db::Connection;
use mixdog_ledger::ledger::UsageLedger;
use mixdog_ledger::reader::UsageReader;
use mixdog_ledger::refresh::Pricer;
use mixdog_ledger::refresh::UsageRefresher;
use mixdog_ledger::share;
use mixdog_ledger::share::Counted;
use mixdog_ledger::share::Spent;
use mixdog_ledger::share::Tasks;
use mixdog_ledger::writer::UsageWriter;
use ring::signature::KeyPair;
use serde_json::Value;
use serde_json::json;

use super::catalogue;
use super::catalogue::Id;
use super::code::Code;
use super::code::Standing;
use super::house::AppFacts;
use super::house::House;
use super::house::Parts;
use super::report::PlanRow;
use super::report::Setup;
use super::report::Tally;
use super::report::code_rows;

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

/// The statistics server, as its README tells it.
struct Fake {
    clock: Arc<AtomicI64>,
    /// How far its clock is ahead of the PC's.
    ahead: AtomicI64,
    /// Statuses it answers with before it does its work again.
    refusals: Mutex<VecDeque<u16>>,
    seen: Mutex<Vec<WireRequest>>,
    file: Mutex<Option<String>>,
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
            (Some(status), _) => (status, String::new()),
            (None, "POST") => (201, json!({ "ticket": format!("ticket-{issued}"), "secret": "secret" }).to_string()),
            (None, "DELETE") => (204, String::new()),
            (None, "PUT") => (200, "{}".to_owned()),
            (None, _) => {
                let file = self.file.lock().unwrap().clone();
                let hash = file.as_ref().map(|file| format!("\"{}.", file.len()));
                headers.extend(hash.clone().map(|hash| ("ETag".to_owned(), format!("{hash}{}\"", now.div_euclid(DAY)))));
                match file {
                    None => (404, String::new()),
                    Some(_) if Self::header(&request, "if-none-match").zip(hash).is_some_and(|(tag, hash)| tag.starts_with(&hash)) => (304, String::new()),
                    Some(file) => (200, file),
                }
            }
        };
        self.seen.lock().unwrap().push(request);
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

fn id(id: Option<Id>) -> Id {
    id.unwrap()
}

#[async_trait]
impl AppFacts for App {
    async fn setup(&self) -> Setup {
        Setup { extensions: BTreeSet::from([id(catalogue::extension("git"))]), connectors: BTreeSet::from([id(catalogue::connector("gmail"))]) }
    }

    async fn plans(&self, used: &[Id]) -> Vec<PlanRow> {
        let row = |provider: &Id| Some(PlanRow { provider: *provider, tier: catalogue::tier(*provider, "Max")?, week_pct: Some(58), usd_per_pct: Some(3.1) });
        used.iter().filter_map(row).collect()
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
        key: key.to_owned(),
        http,
        ledger: Arc::new(ledger.clone()),
        app: Arc::new(App),
        code: code(path.parent().unwrap()),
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
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicI64::new(NOON));
        let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let server = Arc::new(Fake { clock: clock.clone(), ahead: 0.into(), refusals: Mutex::default(), seen: Mutex::default(), file: Mutex::default() });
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
            self.house.tick().await.unwrap();
        }
    }

    async fn join(&self) {
        assert_eq!(self.house.set_sharing(true).await.unwrap().since, Some(self.now()));
        self.house.tick().await.unwrap();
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
        "share": { "role": "lead", "effort": "high", "thread": "thread-1", "turn": "turn-1", "request": true, "taskMs": 9000, "ended": true }
    }))
    .unwrap()
}

fn counted(change: impl FnOnce(&mut Counted)) -> Counted {
    let mut row = Counted {
        role: "lead".to_owned(),
        provider: "anthropic-oauth".to_owned(),
        model: "claude-opus-4-5".to_owned(),
        effort: "high".to_owned(),
        auto: false,
        thread: "thread-1".to_owned(),
        turn: "turn-1".to_owned(),
        request: true,
        failed: false,
        tokens: Some(1000.0),
        usd: Some(0.02),
        speed: Some((100.0, 2000.0)),
        ttft_ms: Some(700.0),
        task_ms: Some(9000.0),
        ended: true,
        used: Vec::new(),
    };
    change(&mut row);
    row
}

#[tokio::test]
async fn without_an_address_there_is_nothing_of_it() {
    let rig = Rig::new("");
    assert_eq!(rig.house.set_sharing(true).await.unwrap(), super::house::Standing::default());
    rig.request("a").await;
    rig.pass(2 * DAY).await;
    assert_eq!(rig.house.figures(7).await.unwrap(), super::house::Figures::default());
    assert_eq!(rig.house.preview().await.unwrap(), None);
    assert!(rig.server.seen.lock().unwrap().is_empty());
    assert!(rig.stored("share:").is_empty());
    assert!(!mixdog_rt::uses::offered());
}

#[tokio::test]
async fn without_a_consent_only_the_published_file_is_looked_at_once_a_day() {
    let rig = Rig::new("http://stats");
    *rig.server.file.lock().unwrap() = Some(rig.publish(&json!({ "kind": "mixdog-stats", "period": 7 })));
    rig.request("a").await;
    rig.pass(3 * DAY - 13 * HOUR).await;
    assert!(rig.stored("share:row:").is_empty() && rig.stored("share:ctl:").is_empty());
    assert_eq!(rig.house.preview().await.unwrap(), None);
    // The window opens on it, and asks again without being counted again.
    assert_eq!(rig.house.figures(7).await.unwrap().figures.unwrap()["period"], 7);
    assert_eq!(rig.house.figures(30).await.unwrap().figures, None, "another period's file is not taken for it");
    let seen = rig.server.seen.lock().unwrap().clone();
    let agent = format!("Mixdog/{}", mixdog_rt::app_version());
    let daily: Vec<_> = seen.iter().filter(|request| Fake::header(request, "user-agent").is_some()).collect();
    assert_eq!(daily.len(), 3, "one for each UTC day");
    for request in &seen {
        assert_eq!((request.method.as_str(), request.body.len()), ("GET", 0));
        assert!(request.url.starts_with("http://stats/v1/public/"));
        for (name, value) in &request.headers {
            assert!(name == "if-none-match" || (name == "user-agent" && *value == agent), "{name}: {value}");
        }
    }
    // The tag of the last answer, a 304 included, tells the server the day this PC asked last.
    let days: Vec<_> = daily.iter().skip(1).map(|request| Fake::header(request, "if-none-match").unwrap()).collect();
    let first = NOON.div_euclid(DAY);
    assert!(days[0].ends_with(&format!(".{first}\"")) && days[1].ends_with(&format!(".{}\"", first + 1)), "{days:?}");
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

    // Nothing goes out before the day has ended and its last requests are in.
    rig.pass(12 * HOUR).await;
    assert!(rig.server.seen("PUT").is_empty());
    assert_eq!(rig.stored("share:row:").len(), 1);
    rig.pass(10 * MINUTE).await;
    let shown = rig.house.preview().await.unwrap().unwrap();
    assert_eq!((shown.day.as_str(), shown.closed), ("2026-03-10", true));
    assert_eq!(shown.body, open.body);
    assert!(rig.stored("share:row:").is_empty());

    rig.request("b").await;
    for _ in 0..40 {
        rig.clock.fetch_add(10 * MINUTE, Ordering::Relaxed);
        let (one, two) = tokio::join!(rig.house.tick(), second.tick());
        one.unwrap();
        two.unwrap();
    }
    let sent = rig.server.seen("PUT");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].url, "http://stats/v1/reports/2026-03-10");
    assert_eq!(Fake::header(&sent[0], "authorization").as_deref(), Some("Bearer ticket-1.secret"));
    assert_eq!(String::from_utf8(sent[0].body.clone()).unwrap(), shown.body);
    assert_eq!(rig.house.preview().await.unwrap().unwrap().day, "2026-03-11");
}

#[tokio::test]
async fn a_report_is_repeated_byte_for_byte_and_a_lost_ticket_is_replaced() {
    let rig = Rig::new("http://stats");
    rig.join().await;
    rig.request("a").await;
    rig.pass(12 * HOUR).await;
    rig.server.refusals.lock().unwrap().extend([503, 429, 401]);
    rig.pass(12 * HOUR).await;
    let sent = rig.server.seen("PUT");
    assert_eq!(sent.len(), 4);
    assert!(sent.iter().all(|request| request.body == sent[0].body && request.url == sent[0].url));
    assert_eq!(rig.server.seen("POST").len(), 2);
    assert_eq!(Fake::header(&sent[3], "authorization").as_deref(), Some("Bearer ticket-2.secret"));
    assert!(rig.stored("share:out:").is_empty() && rig.stored("share:ctl:retry").is_empty());

    // What the server will never take is given up.
    rig.request("b").await;
    rig.server.refusals.lock().unwrap().push_back(410);
    rig.pass(DAY).await;
    assert_eq!(rig.server.seen("PUT").len(), 5);
    assert!(rig.stored("share:out:").is_empty());
}

#[tokio::test]
async fn a_server_that_is_away_is_asked_ever_less() {
    let rig = Rig::new("http://stats");
    rig.join().await;
    rig.request("a").await;
    rig.pass(12 * HOUR).await;
    rig.server.refusals.lock().unwrap().extend([503; 1000]);
    rig.pass(3 * DAY).await;
    let tries = rig.server.seen("PUT").len();
    assert!((8..=24).contains(&tries), "{tries}");
}

#[tokio::test]
async fn leaving_forgets_at_once_and_asks_for_the_deletion_until_it_is_done() {
    let rig = Rig::new("http://stats");
    rig.join().await;
    rig.request("a").await;
    rig.server.refusals.lock().unwrap().extend([503, 503]);
    assert_eq!(rig.house.set_sharing(false).await.unwrap().since, None);
    assert!(rig.stored("share:row:").is_empty() && rig.stored("share:out:").is_empty() && rig.stored("share:ctl:state").is_empty());
    rig.request("b").await;
    assert!(rig.stored("share:row:").is_empty());
    rig.pass(6 * HOUR).await;
    let asked = rig.server.seen("DELETE");
    assert_eq!(asked.len(), 3);
    assert!(asked.iter().all(|request| request.url == "http://stats/v1/tickets/ticket-1"));
    assert!(rig.stored("share:ctl:").is_empty(), "{:?}", rig.stored("share:ctl:"));
    assert!(rig.server.seen("PUT").is_empty());

    rig.join().await;
    assert_eq!(rig.server.seen("POST").len(), 2, "taking part again is a new ticket");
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
async fn figures_with_another_signature_are_not_shown() {
    let rig = Rig::new("http://stats");
    let file = rig.publish(&json!({ "kind": "mixdog-stats", "period": 7, "share": 12 }));
    *rig.server.file.lock().unwrap() = Some(file.replace("12", "99"));
    let forged = rig.house.figures(7).await.unwrap();
    assert_eq!((forged.figures, forged.checked_at, forged.unreachable), (None, None, true));
    *rig.server.file.lock().unwrap() = Some(file);
    let real = rig.house.figures(7).await.unwrap();
    assert_eq!((real.figures.unwrap()["share"].as_i64(), real.checked_at, real.unreachable), (Some(12), Some(NOON), false));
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
    // One that was stopped has no time, and one that went on with another effort is neither's.
    tally.add(counted(|row| (row.auto, row.turn, row.speed, row.ttft_ms, row.tokens, row.usd) = (true, "turn-4".to_owned(), None, None, None, None)));
    let bare = |turn: &str, effort: &str, task_ms: Option<f64>| {
        counted(|row| {
            (row.turn, row.effort, row.speed, row.ttft_ms) = (turn.to_owned(), effort.to_owned(), None, None);
            (row.ended, row.task_ms) = (task_ms.is_some(), task_ms.or(Some(7.0)));
        })
    };
    tally.add(bare("turn-2", "high", None));
    tally.add(bare("turn-3", "high", None));
    tally.add(bare("turn-3", "low", Some(5.0)));
    // An attempt that was given up was paid for, but is no request.
    tally.add(counted(|row| (row.request, row.speed, row.ttft_ms) = (false, None, None)));
    let report = serde_json::to_value(tally.report(&Setup::default(), Vec::new(), Vec::new())).unwrap();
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
    let body: Value = serde_json::from_str(&tally.report(&setup, plans, code).body()).unwrap();
    let run = |role: &str, provider: &str, model: &str, effort: &str| json!({ "role": role, "provider": provider, "model": model, "effort": effort, "requests": 1, "tokS": 50, "ttftMs": 700, "taskTokens": 1000, "taskUsd": 0.02, "taskMs": 9000 });
    let expected = json!({
        "v": 1,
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
    let google = catalogue::provider("antigravity-oauth");
    assert_eq!(catalogue::tier(google, "Google AI Pro").map(Id::as_str), Some("g1-pro-tier"));
    // The words of the app's own lists.
    for effort in mixdog_ai::effort::ALL_EFFORT_LEVELS {
        assert!(catalogue::effort(effort).is_some());
    }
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
        let figures = house.figures(period).await.unwrap();
        assert!(!figures.unreachable);
        assert_eq!(figures.figures.expect("signed by the sample key")["period"], period);
    }
    house.set_sharing(true).await.unwrap();
    house.tick().await.unwrap();
    let rows = |tables: &Value| ["tickets", "reports"].map(|name| tables[name].as_array().unwrap().len());
    assert_eq!(rows(&tables()), [1, 0]);
    ledger.writer.record_queued(record("a", NOON)).await.unwrap();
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
        share::seal(conn, &state.epoch, state.sealed, state.sealed + 1, &[(week_ago, share::Closed { report: None, tasks })])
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
    assert_eq!(rows(&tables()), [0, 0]);
    assert_eq!(house.standing().await.unwrap().since, None);
    drop(ask);
    assert!(node.wait().unwrap().success());
}
