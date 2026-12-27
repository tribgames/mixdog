#![allow(clippy::disallowed_methods, reason = "test fixture I/O")]

use std::path::Path;

use serde_json::json;

use super::*;
use crate::append::UsageRecord;
use crate::append::append_batch;
use crate::sums::build_sums_step;

/// 2026-12-01T12:00:00Z.
const NOON: i64 = 1_796_126_400_000;
const GROK: &str =
    r#"{"pricingModel":"grok-4.7-build-fast","serviceTier":"default","inputCostPerM":4,"outputCostPerM":12,"cacheReadCostPerM":1,"cacheWriteCostPerM":null}"#;
const GROK_LONG_WRONG: &str =
    r#"{"pricingModel":"grok-4.7-build-fast","serviceTier":"default","inputCostPerM":8,"outputCostPerM":24,"cacheReadCostPerM":2,"cacheWriteCostPerM":null}"#;
const GROK_LONG: &str =
    r#"{"pricingModel":"grok-4.7-build-fast","serviceTier":"default","inputCostPerM":6,"outputCostPerM":18,"cacheReadCostPerM":1.5,"cacheWriteCostPerM":null}"#;
const UNMEASURED: &str = r#"{"requestedModel":"gemini","inputTokensKnown":false,"unpricedReason":"unmeasured-input","outputTokensKnown":false}"#;

/// `[provider, model, source type]`, `[input, output, cache read, cache write]`.
fn record(id: &str, at: i64, route: [&str; 3], tokens: [u32; 4], cost: Option<f64>, source: &str, rates: &str) -> UsageRecord {
    let [provider, model, source_type] = route;
    let [input, output, cache_read, cache_write] = tokens;
    serde_json::from_value(json!({
        "id": id, "ts": NOON + at, "day": "2026-12-01", "provider": provider, "model": model, "kind": "oauth",
        "sessionId": "s", "sourceType": source_type, "input": input, "output": output, "cacheRead": cache_read, "cacheWrite": cache_write,
        "costUsd": cost, "costSource": source, "rates": rates, "origin": "live", "durationMs": 100, "account": "default"
    }))
    .unwrap()
}

fn ledger(dir: &Path, rows: &[UsageRecord]) -> Connection {
    let mut conn = Connection::open(dir.join("ledger.sqlite")).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    crate::schema::prepare(&mut conn).unwrap();
    while !build_sums_step(&mut conn, 100).unwrap() {}
    append_batch(&mut conn, rows).unwrap();
    conn
}

/// The records and everything added up of them, by route and session name.
fn holds(conn: &Connection) -> Vec<String> {
    [
        "SELECT e.id,e.ts,r.signature,s.value,e.input,e.output,e.cache_read,e.cache_write,e.cost_usd,e.duration_ms
         FROM usage_events e JOIN usage_routes r ON r.id=e.route JOIN usage_sessions s ON s.id=e.session ORDER BY e.id",
        "SELECT day,rank,provider,model,kind,cost_source,conversation,turns,input,output,cache_read,cache_write,ROUND(cost_usd,6),duration_ms
         FROM daily ORDER BY 1,2,3,4,5,6,7",
        "SELECT day,rank,session_id,tokens FROM day_sessions ORDER BY 1,2,3",
        "SELECT s.value,d.day,r.signature,d.turns,d.input,d.output,d.cache_read,d.cache_write,ROUND(d.cost_usd,6),d.duration_ms,d.speed_output,d.speed_ms
         FROM usage_session_days d JOIN usage_routes r ON r.id=d.route JOIN usage_sessions s ON s.id=d.session ORDER BY 1,2,3",
        "SELECT id FROM usage_requests ORDER BY 1",
    ]
    .iter()
    .flat_map(|sql| {
        let mut stmt = conn.prepare(sql).unwrap();
        let columns = stmt.column_count();
        let text = |row: &rusqlite::Row<'_>| (0..columns).map(|at| Ok(format!("{:?}", row.get_ref(at)?))).collect::<rusqlite::Result<Vec<_>>>();
        stmt.query_map([], text).unwrap().map(|row| row.unwrap().join(" ")).collect::<Vec<_>>()
    })
    .collect()
}

fn correct(conn: &mut Connection) -> usize {
    let plan = plan(conn).unwrap();
    for step in plan.chunks(2) {
        assert_eq!(apply(conn, step).unwrap(), 0);
    }
    plan.len()
}

/// `stored`, corrected, is a ledger that was given `right`; correcting it again finds nothing.
fn becomes(stored: &[UsageRecord], right: &[UsageRecord], corrected: usize) {
    let (dir, right_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut conn = ledger(dir.path(), stored);
    let day_revision = |conn: &Connection| -> i64 { conn.query_row("SELECT rev FROM day_revisions WHERE day='2026-12-01'", [], |r| r.get(0)).unwrap() };
    let revision = day_revision(&conn);
    assert_eq!(correct(&mut conn), corrected);
    assert_eq!(holds(&conn), holds(&ledger(right_dir.path(), right)));
    assert!(day_revision(&conn) > revision, "a stored rollup of the day is read again");
    assert_eq!(correct(&mut conn), 0);
}

fn search(id: &str, at: i64, session: &str, kind: &str, input: u32) -> UsageRecord {
    let cost = f64::from(input) * 4.0 / 1e6 + 0.0012;
    let row = record(id, at, ["grok-oauth", "grok-4.7-build-fast", kind], [input, 100, 0, 0], Some(cost), "subscription", GROK);
    UsageRecord { session_id: format!("asker:native-web-search:{session}"), elapsed_ms: 5.0, ..row }
}

#[test]
fn a_search_stored_twice_is_counted_once_and_a_second_search_stays() {
    let named = "native-web-search";
    let kept = [
        // Two equal searches sent in one moment are two.
        search("own-1", 5, "a", named, 1_000),
        search("own-2", 6, "a", named, 1_000),
        // The record of the search waited for a busy ledger.
        search("own-3", 35_881, "b", named, 1_000),
        // A search of another moment, alone and with the same tokens.
        search("alone", 7, "c", "", 1_000),
        search("other", 8, "d", named, 1_000),
        // One of these two has no record of its own, and nothing says which.
        search("unclear-1", 9, "e", "", 1_000),
        search("unclear-2", 10, "e", "", 1_000),
        search("own-4", 11, "e", named, 1_000),
        // Other tokens are another search.
        search("differs", 12, "f", "", 1_000),
        search("own-5", 13, "f", named, 1_001),
        UsageRecord { session_id: "chat".into(), ..search("chat", 14, "", "", 1_000) },
    ];
    let twins = [search("twin-1", 1, "a", "", 1_000), search("twin-2", 2, "a", "", 1_000), search("twin-3", 3, "b", "", 1_000)];
    becomes(&[&kept[..], &twins[..]].concat(), &kept, 3);
}

#[test]
fn a_request_sent_as_priority_gets_the_priority_price_of_its_time() {
    let standard = r#"{"pricingModel":"gpt-6.2-astra","serviceTier":"default","inputCostPerM":8,"outputCostPerM":40,"cacheReadCostPerM":0.4,"cacheWriteCostPerM":10,"sentSpeedTier":"priority"}"#;
    let priority = r#"{"pricingModel":"gpt-6.2-astra","serviceTier":"default","inputCostPerM":16,"outputCostPerM":80,"cacheReadCostPerM":0.8,"cacheWriteCostPerM":20,"sentSpeedTier":"priority","requestServiceTier":"priority"}"#;
    let sent = |id: &str, cost: f64, rates: &str| {
        record(id, 0, ["openai-oauth", "gpt-6.2-astra", "lead"], [10_000, 1_000, 50_000, 2_000], Some(cost), "subscription", rates)
    };
    let api = |row: UsageRecord| UsageRecord { provider: "openai".into(), kind: "api".into(), cost_source: "catalog".into(), ..row };
    let kept = [
        sent("priced-as-sent", 0.32, priority),
        sent("ultrafast", 0.16, &standard.replace("\"priority\"", "\"ultrafast\"")),
        sent("standard", 0.16, &standard.replace(",\"sentSpeedTier\":\"priority\"", "")),
        sent("unknown-model", 0.16, &standard.replace("gpt-6.2-astra", "gpt-next")),
        // The API served it, and bills it, at the standard tier.
        api(sent("api-served-standard", 0.16, standard)),
        // Its cost is not the one of its rates.
        sent("other-cost", 0.5, standard),
    ];
    let of_api = |rates: &str| rates.replace("\"serviceTier\":\"default\",", "\"serviceTier\":\"priority\",");
    let wrong = [sent("wrong", 0.16, standard), api(sent("wrong-api", 0.16, &of_api(standard)))];
    let right = [sent("wrong", 0.32, priority), api(sent("wrong-api", 0.32, &of_api(priority)))];
    // (10,000 x 8 + 1,000 x 40 + 50,000 x 0.4 + 2,000 x 10) / 1,000,000
    becomes(&[&kept[..], &wrong[..]].concat(), &[&kept[..], &right[..]].concat(), 2);
}

#[test]
fn grok_requests_get_the_price_of_their_prompt_and_of_the_model_that_ran() {
    let of = |id: &str, kind: &str, tokens: [u32; 4], cost: Option<f64>, source: &str, rates: &str| {
        record(id, 0, ["grok-oauth", "grok-4.7-build-fast", kind], tokens, cost, source, rates)
    };
    let asked = r#"{"requestedModel":"claude-haiku-5-5","pricingModel":"claude-haiku-5-5","pricingSource":null,"serviceTier":"default","unpricedReason":"model-not-found"}"#;
    let ran = r#"{"requestedModel":"claude-haiku-5-5","pricingModel":"grok-4.7-build-fast","pricingSource":null,"serviceTier":"default","inputCostPerM":4,"outputCostPerM":12,"cacheReadCostPerM":1,"cacheWriteCostPerM":null}"#;
    let long = [100_000, 1_000, 150_000, 0];
    let kept = [
        of("short", "lead", [1_000, 100, 0, 0], Some(0.0052), "subscription", GROK),
        of("other-kind", "lead", [1_000, 100, 0, 0], None, "unpriced", asked),
        of("no-long-prompt", "lead", [1_000, 100, 0, 0], Some(0.0104), "subscription", GROK_LONG_WRONG),
    ];
    let wrong =
        [of("long", "lead", long, Some(1.124), "subscription", GROK_LONG_WRONG), of("memory", "memory-cycle", [1_000, 100, 500, 0], None, "unpriced", asked)];
    let right = [
        of("long", "lead", long, Some(0.843), "subscription", GROK_LONG),
        of("memory", "memory-cycle", [1_000, 100, 500, 0], Some(0.0057), "subscription", ran),
    ];
    becomes(&[&kept[..], &wrong[..]].concat(), &[&kept[..], &right[..]].concat(), 2);
}

/// A prompt of an Antigravity session that ended at `at` after `ms`, with usage or without.
fn prompt(id: &str, at: i64, ms: f64, measured: bool) -> UsageRecord {
    let (tokens, cost, source, rates) =
        if measured { ([100, 10, 0, 0], Some(0.1), "subscription", r#"{"inputCostPerM":3}"#) } else { ([0; 4], None, "unpriced", UNMEASURED) };
    UsageRecord { duration_ms: ms, ..record(id, at, ["acp-antigravity", "gemini", "cli"], tokens, cost, source, rates) }
}

#[test]
fn the_end_of_a_parked_pause_is_no_request_and_an_unmeasured_request_stays_unknown() {
    let pause = |row: UsageRecord| UsageRecord { cost_source: "none".into(), rates: Some(r#"{"requestedModel":"gemini"}"#.into()), ..row };
    let kept = [
        // A turn's own prompt that ended without usage when a message came; the next had begun by then.
        prompt("own", 10_000, 9_000.0, false),
        prompt("request", 20_000, 10_020.0, true),
        prompt("last", 21_000, 830.0, true),
        // The answer to the last of the prompts, without a measurement: the next prompt is the next turn's.
        prompt("answer", 23_000, 2_010.0, false),
        prompt("turn", 60_000, 5_000.0, true),
        // Steps written before a pause had an outcome of its own: each its own time, one after the other.
        prompt("step-1", 61_000, 900.0, false),
        prompt("step-2", 61_050, 10.0, false),
        prompt("step-3", 61_100, 10.0, true),
        // Another session's prompt over all of it.
        UsageRecord { session_id: "t".into(), ..prompt("aside", 61_060, 60_000.0, false) },
    ];
    let pauses = [prompt("pause-1", 20_090, 110.0, false), prompt("pause-2", 20_180, 100.0, false)];
    let right = pauses.clone().map(pause);
    becomes(&[&kept[..], &pauses[..]].concat(), &[&kept[..], &right[..]].concat(), 2);
}

#[test]
fn imported_records_and_days_with_a_legacy_total_are_left_as_they_are() {
    let dir = tempfile::tempdir().unwrap();
    let wrong = |id: &str, day: &str| {
        let row = record(id, 0, ["grok-oauth", "grok-4.7-build-fast", "lead"], [250_000, 0, 0, 0], Some(2.0), "subscription", GROK_LONG_WRONG);
        UsageRecord { day: day.into(), ..row }
    };
    let imported = UsageRecord { origin: "trace".into(), ..wrong("imported", "2026-12-02") };
    let mut conn = ledger(dir.path(), &[wrong("legacy", "2026-12-01"), wrong("beside-an-import", "2026-12-02"), imported]);
    conn.execute("INSERT INTO legacy_days VALUES ('2026-12-01','{}')", []).unwrap();
    assert_eq!(correct(&mut conn), 0);
}

#[tokio::test]
async fn a_ledger_is_corrected_once_in_steps_and_goes_on_after_an_interruption() {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.sqlite");
    let count = STEP as i64 + 3;
    let rows: Vec<UsageRecord> = (0..count)
        .flat_map(|at| {
            let (session, twin, own) = (format!("m{at}"), format!("twin-{at}"), format!("own-{at}"));
            [search(&twin, at, &session, "", 1_000), search(&own, at, &session, "native-web-search", 1_000)]
        })
        .collect();
    let mut conn =
        ledger(dir.path(), &[&rows[..], &[prompt("before", 0, 9.0, true), prompt("pause", 90, 95.0, false), prompt("after", 900, 830.0, true)]].concat());
    let counted = |id: &str, at: i64| (format!("share:row:{:015}:{id}", NOON + at), json!({ "turn": "t", "request": true, "used": ["x"] }).to_string());
    for (key, value) in [counted("pause", 90), counted("after", 900)] {
        conn.execute("INSERT INTO metadata VALUES (?1,?2)", [key, value]).unwrap();
    }
    let first = plan(&conn).unwrap();
    assert_eq!(first.len(), count as usize + 1);
    assert_eq!(apply(&mut conn, &first[..5]).unwrap(), 0);
    // Another core on the ledger comes with the same plan.
    assert_eq!(apply(&mut conn, &first[..6]).unwrap(), 5);
    drop(conn);

    let writer = UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).unwrap();
    let reader = UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io);
    correct_once(Arc::downgrade(&writer), reader.clone(), NOON).await.unwrap();
    let conn = crate::reader::open_reader(&path).unwrap();
    let number = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(number("SELECT COUNT(*) FROM usage_events"), count + 3);
    assert_eq!(number("SELECT SUM(turns) FROM daily"), count + 2);
    let text = |key: &str| conn.query_row("SELECT value FROM metadata WHERE key=?1", [key], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&text(DONE)).unwrap()["moved"]["twinSearches"]["records"], json!(count - 6));
    // The shared statistics count nothing of the pause any more, and what it says beside stays.
    let pause: Value = serde_json::from_str(&text(&counted("pause", 90).0)).unwrap();
    assert_eq!((&pause["request"], &pause["tokens"], &pause["usd"], &pause["used"]), (&json!(false), &json!(0.0), &json!(0.0), &json!(["x"])));
    assert!(text(&counted("after", 900).0).contains(r#""request":true"#));

    // It is done: the next start reads nothing but that.
    let stamp = writer.commit_stamp().await.unwrap();
    correct_once(Arc::downgrade(&writer), reader.clone(), NOON + 1).await.unwrap();
    assert_eq!(writer.commit_stamp().await.unwrap(), stamp);
    assert_eq!(reader.reads_named("corrections"), 1);
}
