//! What a period's cost was for: the parts of its total, and the conversations it went to.
#![allow(clippy::disallowed_types, clippy::disallowed_methods, reason = "test fixture I/O; mixdog-store::sqlite has not landed")]

use std::path::Path;
use std::sync::Arc;

use mixdog_ledger::append::UsageRecord;
use mixdog_ledger::append::append_batch;
use mixdog_ledger::db::Connection;
use mixdog_ledger::reader::UsageReader;
use mixdog_ledger::schema::prepare;
use mixdog_ledger::stats::UsageStatsOptions;
use mixdog_ledger::sums::build_sums_step;
use serde_json::Value;
use serde_json::json;

/// 2026-01-01T12:00:00Z: the same calendar day in every time zone from UTC-12 to UTC+11.
const NOON_JAN_1: i64 = 1_767_225_600_000 + 43_200_000;

fn ledger(dir: &Path) -> (Connection, Arc<UsageReader>) {
    let path = dir.join("ledger.sqlite");
    let mut conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    prepare(&mut conn).unwrap();
    while !build_sums_step(&mut conn, 100).unwrap() {}
    let tokens = mixdog_rt::testing::tokens();
    (conn, UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io))
}

fn record(n: usize, session: &str, owner: &str, source: &str, cost: f64) -> UsageRecord {
    serde_json::from_value(json!({
        "id": format!("{n:064x}"), "ts": NOON_JAN_1 + n as i64, "day": "2026-01-01", "provider": "p", "model": "m", "kind": "api",
        "sessionId": session, "ownerSessionId": owner, "sourceType": source, "input": 10, "output": 5, "cacheRead": 80, "cacheWrite": 10,
        "costUsd": cost, "costSource": "catalog", "origin": "live", "durationMs": 100
    }))
    .unwrap()
}

/// Two conversations with their agents and searches, and what no conversation asked for.
fn mixed() -> Vec<UsageRecord> {
    [
        ("talk", "", "lead", 0.5),
        ("talk", "", "cache-warm", 0.01),
        ("worker", "talk", "cli", 0.4),
        ("explorer", "worker", "explore", 0.05),
        ("other", "", "lead", 0.1),
        ("other:native-web-search:f00", "", "native-web-search", 0.3),
        ("title", "", "session-title", 0.02),
        ("memory", "", "memory-cycle", 0.03),
        ("nightly", "", "schedule", 0.04),
        ("no-session", "other", "explore", 0.06),
        ("unowned", "", "cli", 0.07),
    ]
    .iter()
    .enumerate()
    .map(|(n, (session, owner, source, cost))| record(n, session, owner, source, *cost))
    .collect()
}

fn options(question: Value) -> UsageStatsOptions {
    serde_json::from_value(question).unwrap()
}

fn round(cost: &Value) -> f64 {
    (cost.as_f64().unwrap() * 1e6).round() / 1e6
}

fn parts(stats: &Value) -> Vec<(&str, f64)> {
    stats["uses"].as_array().unwrap().iter().map(|part| (part["part"].as_str().unwrap(), round(&part["costUsd"]))).collect()
}

fn rows(page: &Value) -> Vec<(&str, f64)> {
    page["conversations"]["rows"].as_array().unwrap().iter().map(|row| (row["sessionId"].as_str().unwrap(), round(&row["costUsd"]))).collect()
}

fn assert_adds_up(stats: &Value) {
    let sum = |key: &str| stats["uses"].as_array().unwrap().iter().map(|part| part[key].as_f64().unwrap()).sum::<f64>();
    for key in ["turns", "tokens", "input", "output", "cacheRead", "cacheWrite"] {
        assert_eq!(sum(key), stats["totals"][key].as_f64().unwrap(), "{key}");
    }
    assert!((sum("costUsd") - stats["totals"]["costUsd"].as_f64().unwrap()).abs() < 1e-9);
}

/// Whole days are read from the day sums and a window from its requests: both say the same.
#[tokio::test]
async fn a_periods_cost_is_split_by_what_it_was_for_and_an_agent_belongs_to_the_conversation_that_called_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut conn, reader) = ledger(dir.path());
    append_batch(&mut conn, &mixed()).unwrap();
    let now = NOON_JAN_1 + 1_000;
    for question in [json!({ "view": "7d" }), json!({ "view": "hour" })] {
        let stats = reader.usage_stats(options(question.clone()), now).await.unwrap();
        assert_eq!(parts(&stats), [("conversation", 0.6), ("agent", 0.58), ("other", 0.4)], "{question}");
        assert_eq!(stats["uses"][0]["cacheHitRate"].as_f64(), Some(0.8));
        assert_adds_up(&stats);

        let mut paged = question.clone();
        paged["page"] = json!(0);
        let page = reader.usage_stats(options(paged), now).await.unwrap();
        assert_eq!(rows(&page), [("talk", 0.96), ("other", 0.4)], "{question}");
        assert_eq!((&page["conversations"]["pageCount"], page.get("totals")), (&json!(1), None));
    }
}

#[tokio::test]
async fn a_historical_days_usage_of_unknown_purpose_is_in_the_last_part() {
    let dir = tempfile::tempdir().unwrap();
    let (mut conn, reader) = ledger(dir.path());
    append_batch(&mut conn, &mixed()).unwrap();
    let bucket = json!({ "turns": 3, "input": 30, "output": 15, "cacheRead": 0, "cacheWrite": 0, "costUsd": 2.0, "costKnownTurns": 3 });
    let mut day = bucket.clone();
    day["models"] = json!({ "p/m": bucket });
    conn.execute("INSERT INTO legacy_days VALUES ('2025-12-31',?1)", [day.to_string()]).unwrap();
    let stats = reader.usage_stats(options(json!({ "view": "7d" })), NOON_JAN_1 + 1_000).await.unwrap();
    assert_eq!(round(&stats["totals"]["costUsd"]), 3.58);
    assert_eq!(parts(&stats), [("conversation", 0.6), ("agent", 0.58), ("other", 2.4)]);
    assert_adds_up(&stats);
}

#[tokio::test]
async fn conversations_come_five_a_page_the_largest_cost_first() {
    let dir = tempfile::tempdir().unwrap();
    let (mut conn, reader) = ledger(dir.path());
    let records: Vec<_> = (1..=7).map(|n| record(n, &format!("c{n}"), "", "lead", n as f64 / 10.0)).collect();
    append_batch(&mut conn, &records).unwrap();
    let page = |at: usize| {
        let reader = reader.clone();
        async move { reader.usage_stats(options(json!({ "view": "7d", "page": at })), NOON_JAN_1 + 1_000).await.unwrap() }
    };
    let first = page(0).await;
    assert_eq!(rows(&first).iter().map(|(id, _)| *id).collect::<Vec<_>>(), ["c7", "c6", "c5", "c4", "c3"]);
    assert_eq!(first["conversations"]["pageCount"], 2);
    let last = page(9).await;
    assert_eq!((rows(&last), &last["conversations"]["page"]), (vec![("c2", 0.2), ("c1", 0.1)], &json!(1)), "a page past the end is the last");
}

#[tokio::test]
async fn a_conversations_share_is_told_while_any_of_its_tokens_are_known() {
    let dir = tempfile::tempdir().unwrap();
    let (mut conn, reader) = ledger(dir.path());
    let unknown = |n: usize, session: &str| {
        let mut row = record(n, session, "", "lead", 0.0);
        (row.input, row.output, row.cache_read, row.cache_write) = (0.0, 0.0, 0.0, 0.0);
        row.rates = Some(r#"{"inputTokensKnown":false}"#.into());
        row
    };
    append_batch(&mut conn, &[record(1, "partly", "", "lead", 0.2), unknown(2, "partly"), unknown(3, "silent")]).unwrap();
    let page = reader.usage_stats(options(json!({ "view": "7d", "page": 0 })), NOON_JAN_1 + 1_000).await.unwrap();
    let shares: Vec<_> = page["conversations"]["rows"].as_array().unwrap().iter().map(|row| row["share"].as_f64()).collect();
    assert_eq!(shares, [Some(1.0), None]);
}

/// An errand or an agent of a run no conversation asked for makes that run no conversation. A session that also talked is
/// one, and so is an old one whose own requests name no source.
#[tokio::test]
async fn a_background_run_is_no_conversation_whatever_it_called() {
    let dir = tempfile::tempdir().unwrap();
    let (mut conn, reader) = ledger(dir.path());
    let runs = ["schedule", "webhook", "memory-cycle", "exec", "heartbeat"];
    let mut sent: Vec<(String, &str, &str, f64)> = Vec::new();
    for run in runs {
        sent.push((run.into(), "", run, 0.01));
        sent.push((run.into(), "", "compaction", 0.01));
        sent.push((run.into(), "", "cache-warm", 0.01));
        sent.push((format!("{run}:native-web-search:f00"), run, "native-web-search", 0.01));
        sent.push((format!("{run}-agent"), run, "cli", 0.1));
    }
    sent.extend([
        ("bot".into(), "", "lead", 0.5),
        ("bot".into(), "", "schedule", 0.02),
        ("bot-agent".into(), "bot", "cli", 0.1),
        ("old".into(), "", "", 0.03),
        ("old-agent".into(), "old", "cli", 0.2),
    ]);
    let records: Vec<_> = sent.iter().enumerate().map(|(n, (session, owner, source, cost))| record(n, session, owner, source, *cost)).collect();
    append_batch(&mut conn, &records).unwrap();
    let now = NOON_JAN_1 + 1_000;
    for view in ["7d", "hour"] {
        let stats = reader.usage_stats(options(json!({ "view": view })), now).await.unwrap();
        assert_eq!(parts(&stats), [("conversation", 0.5), ("agent", 0.8), ("other", 0.25)], "{view}");
        assert_adds_up(&stats);
        let page = reader.usage_stats(options(json!({ "view": view, "page": 0 })), now).await.unwrap();
        assert_eq!(rows(&page), [("bot", 0.6), ("old", 0.2)], "{view}");
    }
    // A window is told while the day sums are being built, too.
    conn.execute_batch("DELETE FROM usage_session_days; UPDATE usage_session_days_state SET complete=0,next=0").unwrap();
    let page = reader.usage_stats(options(json!({ "view": "hour", "page": 0 })), now).await.unwrap();
    assert_eq!(rows(&page), [("bot", 0.6), ("old", 0.2)]);
}

#[tokio::test]
async fn a_part_nothing_was_used_for_has_no_cache_hit_rate() {
    let dir = tempfile::tempdir().unwrap();
    let (mut conn, reader) = ledger(dir.path());
    append_batch(&mut conn, &[record(1, "talk", "", "lead", 0.5)]).unwrap();
    let stats = reader.usage_stats(options(json!({ "view": "7d" })), NOON_JAN_1 + 1_000).await.unwrap();
    let rates: Vec<_> = stats["uses"].as_array().unwrap().iter().map(|part| part["cacheHitRate"].as_f64()).collect();
    assert_eq!(rates, [Some(0.8), None, None]);
}

/// Whole days are split by the day sums; while those are being built no part is told, and a window needs none.
#[tokio::test]
async fn a_period_is_not_split_while_its_day_sums_are_being_built() {
    let dir = tempfile::tempdir().unwrap();
    let (mut conn, reader) = ledger(dir.path());
    append_batch(&mut conn, &mixed()).unwrap();
    conn.execute_batch("DELETE FROM usage_session_days; UPDATE usage_session_days_state SET complete=0,next=0").unwrap();
    let now = NOON_JAN_1 + 1_000;
    let stats = reader.usage_stats(options(json!({ "view": "7d" })), now).await.unwrap();
    assert_eq!((stats.get("uses"), round(&stats["totals"]["costUsd"])), (None, 1.58));
    let page = reader.usage_stats(options(json!({ "view": "7d", "page": 0 })), now).await.unwrap();
    assert!(page["conversations"].is_null());
    let window = reader.usage_stats(options(json!({ "view": "hour" })), now).await.unwrap();
    assert_eq!(parts(&window)[1], ("agent", 0.58));
}

#[tokio::test]
async fn conversation_only_statistics_are_not_split() {
    let dir = tempfile::tempdir().unwrap();
    let (mut conn, reader) = ledger(dir.path());
    append_batch(&mut conn, &mixed()).unwrap();
    let stats = reader.usage_stats(options(json!({ "view": "7d", "source": "conversation" })), NOON_JAN_1 + 1_000).await.unwrap();
    assert!(stats.get("uses").is_none());
}
