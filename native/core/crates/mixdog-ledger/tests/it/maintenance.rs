#![allow(clippy::disallowed_types, clippy::disallowed_methods, reason = "test fixture I/O; mixdog-store::sqlite has not landed")]

use std::collections::BTreeMap;
use std::path::Path;

use mixdog_ledger::LedgerError;
use mixdog_ledger::append::UsageRecord;
use mixdog_ledger::append::append_batch;
use mixdog_ledger::db::Connection;
use mixdog_ledger::maintenance::roll_days;
use mixdog_ledger::maintenance::stale_days;
use mixdog_ledger::maintenance::store_days;
use mixdog_ledger::reader::UsageReader;
use mixdog_ledger::repair::Priced;
use mixdog_ledger::repair::RepairOptions;
use mixdog_ledger::repair::repair_usage_ledger;
use mixdog_ledger::requests::RequestQuery;
use mixdog_ledger::rollup::RollupQuery;
use mixdog_ledger::schema::prepare;
use mixdog_ledger::stats::UsageStatsOptions;
use mixdog_ledger::sums::build_sums_step;

/// 2026-01-01T12:00:00Z: the same calendar day in every time zone from UTC-12 to UTC+11.
const NOON_JAN_1: i64 = 1_767_225_600_000 + 43_200_000;

fn record(id: &str, ts: i64, day: &str, provider: &str, cost: Option<f64>, source: &str) -> UsageRecord {
    serde_json::from_value(serde_json::json!({
        "id": id, "ts": ts, "day": day, "provider": provider, "model": "m", "kind": "api",
        "sessionId": "s1", "sourceType": "user", "input": 10, "output": 5, "cacheRead": 1, "cacheWrite": 2,
        "costUsd": cost, "costSource": source, "origin": "live", "durationMs": 100
    }))
    .unwrap()
}

fn ledger(dir: &Path) -> Connection {
    let mut conn = Connection::open(dir.join("ledger.sqlite")).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    prepare(&mut conn).unwrap();
    while !build_sums_step(&mut conn, 100).unwrap() {}
    conn
}

fn options() -> RepairOptions {
    RepairOptions { through_ts: 10_000_000_000_000, only_unpriced: true, ..RepairOptions::default() }
}

/// Every row of `sql`, as text.
fn rows(conn: &Connection, sql: &str) -> Vec<String> {
    let mut stmt = conn.prepare(sql).unwrap();
    let columns = stmt.column_count();
    stmt.query_map([], |row| (0..columns).map(|at| Ok(format!("{:?}", row.get_ref(at)?))).collect::<rusqlite::Result<Vec<_>>>())
        .unwrap()
        .map(|row| row.unwrap().join(" "))
        .collect()
}

/// Everything of the records a repair must leave as it is.
fn kept(conn: &Connection) -> Vec<String> {
    rows(conn, "SELECT id,ts,day,session,input,output,cache_read,cache_write,duration_ms FROM usage_events ORDER BY id")
}

#[test]
fn repair_reprices_and_keeps_every_other_field_of_the_records() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = ledger(dir.path());
    let rows = [record("a", 1_000, "2026-01-01", "p", None, "unpriced"), record("b", 2_000, "2026-01-01", "p", Some(0.5), "catalog")];
    append_batch(&mut conn, &rows).unwrap();
    let before = kept(&conn);

    let mut price = |_: &_| Ok(Priced { cost_usd: Some(0.25), rates: None });
    let report = repair_usage_ledger(&mut conn, &options(), 5_000, &mut price).unwrap();
    assert_eq!((report.repriced, report.still_unpriced, report.reattributed), (1, 0, 0));
    assert_eq!(report.integrity, Some(1), "the one record written was found as it was");
    assert_eq!(kept(&conn), before);

    let costs: Vec<Option<f64>> =
        conn.prepare("SELECT cost_usd FROM usage_events ORDER BY ts").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(costs, [Some(0.25), Some(0.5)]);
    let daily: f64 = conn.query_row("SELECT SUM(cost_usd) FROM daily", [], |r| r.get(0)).unwrap();
    assert_eq!(daily, 0.75);

    // No copy of the ledger is made beside it.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().filter(|e| e.as_ref().unwrap().path().is_dir()).count(), 0);

    // A second repair has nothing to do and writes nothing.
    let again = repair_usage_ledger(&mut conn, &options(), 6_000, &mut price).unwrap();
    assert!(again.integrity.is_none() && again.repriced == 0);
}

/// A repair moves its own records' share of the totals and touches no day it has no record of: rebuilding the totals of
/// 1.8 million records to price 7,898 of one day held the writer for 46 seconds.
#[test]
fn a_repair_leaves_the_totals_as_if_its_records_had_come_priced_and_the_other_days_untouched() {
    let of = |cost: Option<f64>, source: &str| {
        let mut background = record("d", 2_002, "2026-01-02", "p", cost, source);
        background.source_type = "schedule".into();
        let mut imported = record("e", 2_003, "2026-01-02", "p", cost, source);
        imported.origin = "gateway".into();
        vec![
            record("a", 1_000, "2026-01-01", "p", Some(0.5), "catalog"),
            record("b", 2_000, "2026-01-02", "p", Some(0.5), "catalog"),
            record("c", 2_001, "2026-01-02", "p", cost, source),
            background,
            imported,
            // Another model of the day, which has no price: it stays where it is.
            UsageRecord { model: "free".into(), ..record("f", 2_004, "2026-01-02", "p", None, "unpriced") },
        ]
    };
    let (repaired_dir, priced_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (mut repaired, mut priced) = (ledger(repaired_dir.path()), ledger(priced_dir.path()));
    append_batch(&mut repaired, &of(None, "unpriced")).unwrap();
    append_batch(&mut priced, &of(Some(0.25), "catalog")).unwrap();
    let first_day = "SELECT rev FROM day_revisions WHERE day='2026-01-01'";
    let untouched = rows(&repaired, first_day);

    let mut price = |request: &mixdog_ledger::repair::PriceRequest| Ok(Priced { cost_usd: (request.model == "m").then_some(0.25), rates: None });
    let report = repair_usage_ledger(&mut repaired, &options(), 5_000, &mut price).unwrap();

    assert_eq!((report.repriced, report.still_unpriced, report.integrity), (3, 1, Some(3)));
    for totals in ["SELECT * FROM daily ORDER BY 1,2,3,4,5,6,7", "SELECT * FROM day_sessions ORDER BY 1,2,3"] {
        assert_eq!(rows(&repaired, totals), rows(&priced, totals), "{totals}");
    }
    assert_eq!(rows(&repaired, first_day), untouched, "a day without a repaired record is not written");
}

#[tokio::test]
async fn repricing_keeps_missing_output_unknown_in_the_request_list() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = ledger(dir.path());
    let mut unmeasured = record("no-usage", 1_000, "2026-01-01", "cursor-api", None, "unpriced");
    unmeasured.input = 0.0;
    unmeasured.output = 0.0;
    unmeasured.cache_read = 0.0;
    unmeasured.cache_write = 0.0;
    unmeasured.rates = Some(r#"{"inputTokensKnown":false,"outputTokensKnown":false}"#.into());
    append_batch(&mut conn, &[unmeasured]).unwrap();
    repair_usage_ledger(&mut conn, &options(), 5_000, &mut |_| Ok(Priced { cost_usd: None, rates: None })).unwrap();

    let tokens = mixdog_rt::testing::tokens();
    let reader = UsageReader::new(&dir.path().join("ledger.sqlite"), tokens.interactive_io, tokens.maintenance_io);
    let page = reader.requests_page(RequestQuery { to_ms: 5_000, ..RequestQuery::default() }).await.unwrap();
    assert_eq!(page["requests"][0]["status"], "completed");
    assert_eq!(page["requests"][0]["output"], serde_json::Value::Null);
}

#[test]
fn repair_rejects_an_invalid_price_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = ledger(dir.path());
    append_batch(&mut conn, &[record("a", 1_000, "2026-01-01", "p", None, "unpriced")]).unwrap();
    let mut price = |_: &_| Ok(Priced { cost_usd: Some(-1.0), rates: None });
    let error = repair_usage_ledger(&mut conn, &options(), 5_000, &mut price).unwrap_err();
    assert!(matches!(error, LedgerError::RepairPrice));
    let cost: Option<f64> = conn.query_row("SELECT cost_usd FROM usage_events", [], |r| r.get(0)).unwrap();
    assert_eq!(cost, None);

    let bad = RepairOptions { through_ts: 0, ..RepairOptions::default() };
    assert!(repair_usage_ledger(&mut conn, &bad, 1, &mut price).is_err());
}

#[test]
fn repair_moves_a_provider_and_updates_the_route() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = ledger(dir.path());
    append_batch(&mut conn, &[record("a", 1_000, "2026-01-01", "old", Some(0.5), "catalog")]).unwrap();
    let before = kept(&conn);
    let opts = RepairOptions {
        through_ts: 10_000_000_000_000,
        provider_overrides: BTreeMap::from([("old".to_string(), "new-oauth".to_string())]),
        ..RepairOptions::default()
    };
    let mut price = |request: &mixdog_ledger::repair::PriceRequest| {
        assert_eq!((request.provider.as_str(), request.kind.as_str()), ("new-oauth", "oauth"));
        Ok(Priced { cost_usd: Some(0.0), rates: None })
    };
    let report = repair_usage_ledger(&mut conn, &opts, 5_000, &mut price).unwrap();
    assert_eq!(report.reattributed, 1);
    assert_eq!(kept(&conn), before);
    let (provider, source): (String, String) = conn.query_row("SELECT provider,cost_source FROM events", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((provider.as_str(), source.as_str()), ("new-oauth", "subscription"));
}

/// One step of the day cache, as the writer and its maintenance job take it; how many days it stored.
fn step(conn: &mut Connection, now: i64) -> usize {
    let days = stale_days(conn, now).unwrap();
    let rolled = roll_days(conn, &days).unwrap();
    store_days(conn, &rolled).unwrap();
    days.len()
}

#[tokio::test]
async fn stale_days_are_stored_in_bounded_steps_and_the_cache_answers_the_rollup() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = ledger(dir.path());
    let rows: Vec<_> =
        (0..20).map(|i| record(&format!("r{i}"), NOON_JAN_1 + i * 86_400_000, &format!("2026-01-{:02}", i + 1), "p", Some(0.1), "catalog")).collect();
    append_batch(&mut conn, &rows).unwrap();
    // Well after every stored day (they are named 2026-01-xx), so all of them are completed.
    let now = 1_800_000_000_000_i64;

    let steps: Vec<usize> = std::iter::from_fn(|| Some(step(&mut conn, now)).filter(|days| *days > 0)).collect();
    assert_eq!(steps, [8, 8, 4]);

    // The day cache answers what the ledger computes directly.
    let tokens = mixdog_rt::testing::tokens();
    let reader = UsageReader::new(&dir.path().join("ledger.sqlite"), tokens.interactive_io, tokens.maintenance_io);
    let cached = reader.rollup(RollupQuery::default()).await.unwrap();
    let cached_days = cached["days"].as_object().unwrap();
    assert_eq!(cached_days.len(), 20);
    for i in 0..20 {
        let day = format!("2026-01-{:02}", i + 1);
        let stored: String = conn.query_row("SELECT value FROM rollup_days WHERE day=?1", [&day], |r| r.get(0)).unwrap();
        let stored: serde_json::Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(&cached_days[&day], &stored, "day {day}");
    }

    // A new record moves its day's fingerprint: the next step stores exactly that day.
    append_batch(&mut conn, &[record("late", NOON_JAN_1 + 500, "2026-01-01", "p", Some(0.2), "catalog")]).unwrap();
    assert_eq!(stale_days(&conn, now).unwrap(), ["2026-01-01"]);

    // One that lands between the reading of a day and its storing leaves the day due.
    let read_before = roll_days(&conn, &stale_days(&conn, now).unwrap()).unwrap();
    append_batch(&mut conn, &[record("later", NOON_JAN_1 + 600, "2026-01-01", "p", Some(0.2), "catalog")]).unwrap();
    store_days(&mut conn, &read_before).unwrap();
    assert_eq!(step(&mut conn, now), 1);
    assert_eq!(step(&mut conn, now), 0);
}

/// A cache hit rate is that of the requests whose input was measured, for the totals, a provider and a model alike: a
/// request of unknown input leaves it as it was, and a route with none measured has none.
#[tokio::test]
async fn a_cache_hit_rate_covers_the_measured_requests_of_a_period_that_holds_unmeasured_ones() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = ledger(dir.path());
    let request = |id: &str, model: &str, known: bool| {
        let mut row = record(id, NOON_JAN_1, "2026-01-01", "acp-antigravity", None, "unpriced");
        row.model = model.into();
        (row.input, row.cache_read, row.cache_write) = if known { (50.0, 900.0, 50.0) } else { (0.0, 0.0, 0.0) };
        row.rates = (!known).then(|| r#"{"inputTokensKnown":false}"#.into());
        row
    };
    append_batch(&mut conn, &[request("a", "m", true), request("b", "m", false), request("c", "silent", false)]).unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let reader = UsageReader::new(&dir.path().join("ledger.sqlite"), tokens.interactive_io, tokens.maintenance_io);
    let options = UsageStatsOptions { days: serde_json::json!(7), ..UsageStatsOptions::default() };
    let stats = reader.usage_stats(options, NOON_JAN_1 + 1).await.unwrap();
    let provider = &stats["providers"][0];
    for bucket in [&stats["totals"], provider] {
        assert_eq!((bucket["cacheHitRate"].as_f64(), bucket["unmeasuredTurns"].as_f64()), (Some(0.9), Some(2.0)), "{bucket}");
    }
    let rates: BTreeMap<_, _> =
        provider["models"].as_array().unwrap().iter().map(|row| (row["model"].as_str().unwrap(), row["cacheHitRate"].as_f64())).collect();
    assert_eq!(rates, BTreeMap::from([("m", Some(0.9)), ("silent", None)]));
}

/// Requests whose provider reported no input are counted as such on their day, their route and their hour, beside the
/// measured ones; a day stored by a release that dropped them is served as it stands, its count added by the read.
#[tokio::test]
async fn requests_of_unknown_input_are_counted_on_every_day_and_a_day_stored_without_them_stays_valid() {
    let dir = tempfile::tempdir().unwrap();
    let mut conn = ledger(dir.path());
    let unknown = |id: &str, ts: i64, source: &str| {
        let mut row = record(id, ts, "2026-01-01", "acp-antigravity", None, "unpriced");
        (row.input, row.output, row.cache_read, row.cache_write) = (0.0, 0.0, 0.0, 0.0);
        row.source_type = source.into();
        row.rates = Some(r#"{"inputTokensKnown":false}"#.into());
        row
    };
    let rows = [
        unknown("u1", NOON_JAN_1, "user"),
        unknown("u2", NOON_JAN_1 + 1, "schedule"),
        record("m", NOON_JAN_1 + 2, "2026-01-01", "acp-antigravity", Some(0.1), "catalog"),
    ];
    append_batch(&mut conn, &rows).unwrap();
    let now = 1_800_000_000_000_i64;
    let tokens = mixdog_rt::testing::tokens();
    let reader = UsageReader::new(&dir.path().join("ledger.sqlite"), tokens.interactive_io, tokens.maintenance_io);
    let expect = |rollup: &serde_json::Value| {
        let day = &rollup["days"]["2026-01-01"];
        let route = &day["models"]["acp-antigravity/m"];
        for (bucket, unmeasured) in [(day, 2), (route, 2), (&day["conversation"], 1), (&route["conversation"], 1)] {
            assert_eq!(bucket["unmeasuredTurns"], unmeasured, "{bucket}");
        }
        assert_eq!(day["turns"], 3);
    };
    expect(&reader.rollup(RollupQuery::default()).await.unwrap());
    let window = RollupQuery { from_ms: Some(NOON_JAN_1), to_ms: Some(NOON_JAN_1 + 10), hourly_day: Some("2026-01-01".into()), ..RollupQuery::default() };
    let rolling = reader.rollup(window).await.unwrap();
    expect(&rolling);
    let hours: Vec<_> = rolling["hourly"]["rows"].as_array().unwrap().iter().map(|row| row["unmeasuredTurns"].clone()).collect();
    assert_eq!(hours, [1, 1, 0]);

    assert_eq!((step(&mut conn, now), step(&mut conn, now)), (1, 0));
    // What 1.5.9 stored for the day; the changed output shows that the stored day is what is answered.
    let older = r#"json_set(json_remove(value,'$.countsUnknownInput'),'$.unmeasuredTurns',0,'$.output',777,'$.models."acp-antigravity/m".unmeasuredTurns',0,
        '$.models."acp-antigravity/m".output',777)"#;
    conn.execute(&format!("UPDATE rollup_days SET value={older}"), []).unwrap();
    let stored = self::rows(&conn, "SELECT * FROM rollup_days");
    assert!(stale_days(&conn, now).unwrap().is_empty(), "a day stored without the counts stays valid");
    let after = UsageReader::new(&dir.path().join("ledger.sqlite"), tokens.interactive_io, tokens.maintenance_io);
    let options = UsageStatsOptions { days: serde_json::json!(7), ..UsageStatsOptions::default() };
    let stats = after.usage_stats(options, NOON_JAN_1 + 86_400_000).await.unwrap();
    assert_eq!((stats["totals"]["unmeasuredTurns"].as_f64(), stats["totals"]["output"].as_f64()), (Some(2.0), Some(777.0)));
    assert_eq!(self::rows(&conn, "SELECT * FROM rollup_days"), stored);
}

/// Two processes keep one ledger: the rollup one of them read before the other wrote the day neither replaces nor deletes
/// the newer one the other stored.
#[test]
fn a_rollup_older_than_the_day_leaves_another_processs_newer_one_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let (mut ours, mut theirs) = (ledger(dir.path()), ledger(dir.path()));
    let now = 1_800_000_000_000_i64;
    append_batch(&mut ours, &[record("a", NOON_JAN_1, "2026-01-01", "p", Some(0.1), "catalog")]).unwrap();
    // The second day holds nothing yet: storing it means deleting its row.
    let days = ["2026-01-01".to_owned(), "2026-01-02".to_owned()];
    let older = roll_days(&ours, &days).unwrap();

    let newer =
        [record("b", NOON_JAN_1 + 1, "2026-01-01", "p", Some(0.2), "catalog"), record("c", NOON_JAN_1 + 86_400_000, "2026-01-02", "p", Some(0.2), "catalog")];
    append_batch(&mut theirs, &newer).unwrap();
    assert_eq!(step(&mut theirs, now), 2);
    let stored = rows(&theirs, "SELECT * FROM rollup_days ORDER BY day");

    store_days(&mut ours, &older).unwrap();
    assert_eq!(rows(&ours, "SELECT * FROM rollup_days ORDER BY day"), stored);
    assert!(stale_days(&ours, now).unwrap().is_empty(), "reads go on finding both days stored");
}
