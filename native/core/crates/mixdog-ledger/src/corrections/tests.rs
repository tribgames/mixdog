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
        "SELECT * FROM usage_requests ORDER BY 1",
        "SELECT * FROM usage_request_first_output ORDER BY 1",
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
        apply(conn, step).unwrap();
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
    let served = |tier: &str| standard.replace("\"serviceTier\":\"default\"", &format!("\"serviceTier\":\"{tier}\""));
    let api = |row: UsageRecord| UsageRecord { provider: "openai".into(), kind: "api".into(), cost_source: "catalog".into(), ..row };
    let kept = [
        sent("priced-as-sent", 0.32, priority),
        sent("ultrafast", 0.16, &standard.replace("\"priority\"", "\"ultrafast\"")),
        sent("standard", 0.16, &standard.replace(",\"sentSpeedTier\":\"priority\"", "")),
        sent("unknown-model", 0.16, &standard.replace("gpt-6.2-astra", "gpt-next")),
        // An answer that names a premium tier may be priced at it.
        sent("served-premium", 0.16, &served("priority")),
        api(sent("api-served-premium", 0.16, &served("priority"))),
        api(sent("api-served-standard", 0.16, standard)),
        // Its cost is not the one of its rates.
        sent("other-cost", 0.5, standard),
    ];
    // (10,000 x 8 + 1,000 x 40 + 50,000 x 0.4 + 2,000 x 10) / 1,000,000
    becomes(&[&kept[..], &[sent("wrong", 0.16, standard)]].concat(), &[&kept[..], &[sent("wrong", 0.32, priority)]].concat(), 1);

    // What the shared statistics counted of it follows, its speed included.
    let dir = tempfile::tempdir().unwrap();
    let mut conn = ledger(dir.path(), &[sent("wrong", 0.16, standard)]);
    let key = format!("share:row:{NOON:015}:wrong");
    conn.execute("INSERT INTO metadata VALUES (?1,?2)", [&key, &json!({ "turn": "t", "request": true, "usd": 0.16 }).to_string()]).unwrap();
    assert_eq!(correct(&mut conn), 1);
    let counted: String = conn.query_row("SELECT value FROM metadata WHERE key=?1", [&key], |r| r.get(0)).unwrap();
    let counted: Value = serde_json::from_str(&counted).unwrap();
    assert_eq!((&counted["usd"], &counted["paidSpeed"]), (&json!(0.32), &json!(true)));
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

#[test]
fn a_step_that_only_waited_for_its_tools_is_no_request_once_its_prompt_is_settled() {
    let priced_as = r#"{"pricingModel":"gemini-4-neon","pricingSource":"models.dev"}"#;
    let untold = r#"{"pricingModel":"gemini-4-neon","pricingSource":"models.dev","inputTokensKnown":false,"unpricedReason":"unmeasured-input","outputTokensKnown":false}"#;
    let image = r#"{"pricingModel":"antigravity-image","pricingSource":null,"images":1,"unpricedReason":"model-not-found","outputTokensKnown":false}"#;
    let of = |id: &str, at: i64, provider: &str, session: &str, rates: &str| UsageRecord {
        session_id: session.into(),
        ..record(id, at, [provider, "gemini-4-neon", "lead"], [0; 4], None, "unpriced", rates)
    };
    let agent = |id: &str, at: i64, session: &str| of(id, at, "acp-antigravity", session, untold);
    let settles = |id: &str, provider: &str, session: &str| UsageRecord {
        input: 1_000.0,
        cost_usd: Some(0.003),
        cost_source: "subscription".into(),
        ..of(id, 10, provider, session, priced_as)
    };
    let kept = [
        settles("settles", "acp-antigravity", "a"),
        settles("no-session-settles", "acp-antigravity", ""),
        settles("other-settles", "antigravity-oauth", "b"),
        agent("ended-untold", 11, "a"),
        agent("other-session", 1, "b"),
        agent("no-session", 1, ""),
        UsageRecord { status: "failed".into(), ..agent("failed", 1, "a") },
        of("image", 1, "acp-antigravity", "a", image),
        of("searched", 1, "acp-antigravity", "a", &untold.replace("\"unpricedReason\"", "\"webSearchCalls\":1,\"unpricedReason\"")),
        of("other-provider", 1, "antigravity-oauth", "b", untold),
    ];
    // The only request of the session on its day.
    let day_before =
        |row: UsageRecord| UsageRecord { day: "2026-11-30".into(), requested_model: "claude-opus-5-5".into(), status: "substituted".into(), ..row };
    let wrong = [UsageRecord { ttft_ms: Some(40.0), ..agent("parked", 1, "a") }, day_before(agent("parked-before", 0, "a"))];
    let waited = |id: &str, at: i64, rates: &str| UsageRecord {
        cost_source: "none".into(),
        duration_ms: 0.0,
        elapsed_ms: 100.0,
        ..of(id, at, "acp-antigravity", "a", rates)
    };
    let right = [waited("parked", 1, priced_as), day_before(waited("parked-before", 0, priced_as))];
    becomes(&[&kept[..], &wrong[..]].concat(), &[&kept[..], &right[..]].concat(), 2);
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
async fn a_route_that_cannot_be_read_is_left_out_and_nothing_is_corrected_before_the_history_is_imported() {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.sqlite");
    let long = |id: &str, model: &str, rates: &str| record(id, 0, ["grok-oauth", model, "lead"], [250_000, 0, 0, 0], Some(2.0), "subscription", rates);
    let mut rows =
        vec![long("wrong", "grok-4.7-build-fast", GROK_LONG_WRONG), search("twin", 1, "a", "", 1_000), search("own", 2, "a", "native-web-search", 1_000)];
    rows.extend(["", "null", "{"].map(|rates| long(&format!("damaged-{rates}"), "grok-4.7-build-fast", rates)));
    drop(ledger(dir.path(), &rows));
    let conn = Connection::open(&path).unwrap();
    conn.execute("INSERT INTO usage_routes (signature) VALUES ('{}')", []).unwrap();
    let cost = || conn.query_row("SELECT ROUND(SUM(cost_usd),6) FROM usage_events", [], |r| r.get::<_, f64>(0)).unwrap();
    let before = cost();

    let writer = UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).unwrap();
    let reader = UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io);
    for (through, corrected) in [(NOON - 1, 0.0), (NOON, -0.5 - 0.0052)] {
        conn.execute("INSERT OR REPLACE INTO metadata VALUES ('importedThrough',?1)", [through.to_string()]).unwrap();
        correct_once(Arc::downgrade(&writer), reader.clone(), NOON).await.unwrap();
        assert!((cost() - before - corrected).abs() < 1e-6, "imported through {through}: {} -> {}", before, cost());
    }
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
    let mut conn = ledger(dir.path(), &rows);
    let last = count - 1;
    let (twin, own) = (format!("twin-{last}"), format!("own-{last}"));
    let counted = |id: &str| (format!("share:row:{:015}:{id}", NOON + last), json!({ "turn": "t", "request": true, "used": ["x"] }).to_string());
    for (key, value) in [counted(&twin), counted(&own), ("importedThrough".to_owned(), NOON.to_string())] {
        conn.execute("INSERT INTO metadata VALUES (?1,?2)", [key, value]).unwrap();
    }
    let first = plan(&conn).unwrap();
    assert_eq!(first.len(), count as usize);
    apply(&mut conn, &first[..5]).unwrap();
    // Another core on the ledger comes with the same plan.
    apply(&mut conn, &first[..6]).unwrap();
    drop(conn);

    let writer = UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).unwrap();
    let reader = UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io);
    correct_once(Arc::downgrade(&writer), reader.clone(), NOON).await.unwrap();
    let conn = crate::reader::open_reader(&path).unwrap();
    let number = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!((number("SELECT COUNT(*) FROM usage_events"), number("SELECT SUM(turns) FROM daily")), (count, count));
    let text = |key: &str| conn.query_row("SELECT value FROM metadata WHERE key=?1", [key], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&text(DONE)).unwrap()["moved"]["twinSearches"]["records"], json!(count - 6));
    // The shared statistics count nothing of the twin any more, and what its row says beside stays.
    let gone: Value = serde_json::from_str(&text(&counted(&twin).0)).unwrap();
    assert_eq!((&gone["request"], &gone["tokens"], &gone["usd"], &gone["used"]), (&json!(false), &json!(0.0), &json!(0.0), &json!(["x"])));
    assert!(text(&counted(&own).0).contains(r#""request":true"#));

    // It is done: the next start reads nothing but that, whatever an earlier release has written since.
    let late = [search("late-twin", 900, "late", "", 1_000), search("late-own", 900, "late", "native-web-search", 1_000)];
    append_batch(&mut Connection::open(&path).unwrap(), &late).unwrap();
    let stamp = writer.commit_stamp().await.unwrap();
    correct_once(Arc::downgrade(&writer), reader.clone(), NOON + 1).await.unwrap();
    assert_eq!(writer.commit_stamp().await.unwrap(), stamp);
    assert_eq!(reader.reads_named("corrections"), 1);

    // A correction the note does not name runs, and those it names do not.
    for (missing, records) in [("priority", count + 2), ("twinSearches", count + 1)] {
        let mut note: Value = serde_json::from_str(&text(DONE)).unwrap();
        note["moved"].as_object_mut().unwrap().remove(missing);
        writer.put_note(DONE, note.to_string()).await.unwrap();
        correct_once(Arc::downgrade(&writer), reader.clone(), NOON + 1).await.unwrap();
        assert_eq!(number("SELECT COUNT(*) FROM usage_events"), records, "{missing}");
    }
}
