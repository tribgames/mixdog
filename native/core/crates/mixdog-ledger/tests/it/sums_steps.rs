//! The day sums on the production path (a `UsageWriter` that builds them itself): they are the
//! exact numbers Node's whole-session `SUM` stores, and a build interrupted at any point resumes.
#![allow(clippy::disallowed_types, clippy::disallowed_methods, reason = "test fixture I/O; mixdog-store::sqlite has not landed")]

use std::path::Path;

use mixdog_ledger::append::UsageRecord;
use mixdog_ledger::append::append_batch;
use mixdog_ledger::db::Connection;
use mixdog_ledger::reader::UsageReader;
use mixdog_ledger::schema::prepare;
use mixdog_ledger::stats::session_usage_snapshot;
use mixdog_ledger::sums::build_sums_step;
use mixdog_ledger::sums::sums_complete;
use mixdog_ledger::writer::UsageWriter;

/// A ledger holding `records` whose sums are not built yet.
fn unbuilt(path: &Path, records: &[UsageRecord]) {
    let mut conn = Connection::open(path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    prepare(&mut conn).unwrap();
    for chunk in records.chunks(500) {
        append_batch(&mut conn, chunk).unwrap();
    }
    conn.execute_batch("DELETE FROM usage_session_days; UPDATE usage_session_days_state SET complete=0,next=0").unwrap();
}

fn record(n: u64, session: &str) -> UsageRecord {
    serde_json::from_value(serde_json::json!({
        "id": format!("{n:064x}"), "ts": 1_000 + n, "day": "2026-01-01", "provider": "p", "model": "m",
        "kind": "api", "sessionId": session, "sourceType": "user", "input": 10, "output": 5,
        "cacheRead": 1, "cacheWrite": 2, "costUsd": 0.5, "costSource": "catalog", "origin": "live",
        "durationMs": 100
    }))
    .unwrap()
}

/// The cursor is the only build state, so a build stopped anywhere (the process died) resumes
/// from the writer's next open and ends with every record counted once.
#[tokio::test]
async fn a_build_interrupted_midway_resumes_after_a_reopen() {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.sqlite");
    let records: Vec<UsageRecord> = (0..40_u64).flat_map(|session| (0..25).map(move |i| record(session * 100 + i, &format!("s{session}")))).collect();
    unbuilt(&path, &records);

    // A build that got three steps far, then stopped.
    {
        let mut conn = Connection::open(&path).unwrap();
        for _ in 0..3 {
            assert!(!build_sums_step(&mut conn, 100).unwrap());
        }
        let next: i64 = conn.query_row("SELECT next FROM usage_session_days_state", [], |r| r.get(0)).unwrap();
        assert!(next > 0 && !sums_complete(&conn).unwrap());
        // A record lands on a session it has built and on one it has not.
        append_batch(&mut conn, &[record(7_000, "s0"), record(5_000, "s39")]).unwrap();
    }

    let writer = UsageWriter::open_with_build_budget(tokens.sqlite_writer_thread, tokens.maintenance_io, &path, 100).unwrap();
    writer.sums_built().await.unwrap();

    let conn = Connection::open(&path).unwrap();
    let (counted, events): (i64, i64) =
        conn.query_row("SELECT (SELECT SUM(turns) FROM usage_session_days),(SELECT COUNT(*) FROM usage_events)", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((counted, events), (1_002, 1_002));
    let mismatched: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM (
               SELECT session,day,route,COUNT(*) t,SUM(input) i,SUM(cost_usd) c FROM usage_events GROUP BY session,day,route
               EXCEPT SELECT session,day,route,turns,input,cost_usd FROM usage_session_days)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(mismatched, 0);
}

/// A session of 1,000 records at 0.000001 and one at 0.0000005. Summed whole it is 0.0010004999999999999, which the
/// six-decimal display writes as 0.001; sums added slice by slice would show 0.001001.
#[tokio::test]
async fn a_large_session_sums_whole_and_its_cost_displays_at_six_decimals() {
    let priced = |n: u64, cost: f64| -> UsageRecord {
        serde_json::from_value(serde_json::json!({
            "id": format!("{n:064x}"), "ts": 1_000 + n, "day": "2026-01-01", "provider": "p", "model": "m",
            "kind": "api", "sessionId": "rounding", "sourceType": "user", "input": 10, "output": 5,
            "cacheRead": 1, "cacheWrite": 2, "costUsd": cost, "costSource": "catalog", "origin": "live",
            "durationMs": 100
        }))
        .unwrap()
    };
    let mut records: Vec<UsageRecord> = (0..1_000).map(|n| priced(n, 0.000001)).collect();
    records.push(priced(1_000, 0.0000005));
    assert_eq!(records.len(), 1_001);

    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.sqlite");
    unbuilt(&path, &records);
    // The default budget: the session is larger than a batch and is still summed whole.
    let writer = UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).unwrap();
    writer.sums_built().await.unwrap();

    let reader = UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io);
    let usage = reader.session_usage(vec!["rounding".into()], vec![]).await.unwrap();
    assert_eq!(usage["turns"], 1_001);
    assert_eq!(usage["input"], 10_010);
    assert_eq!(usage["costUsd"].as_f64().unwrap(), 0.0010004999999999999);
    let snapshot = session_usage_snapshot(&usage);
    assert_eq!(snapshot["costUsd"], 0.001);
    assert_eq!(snapshot["turns"], 1_001);
    assert_eq!(snapshot["costKnownTurns"], 1_001);
}

/// Five intermediary parked ACP sends (`cost_source = "none"`, `duration_ms = 0`, `elapsed_ms > 0`)
/// plus one settled `acp-antigravity` prompt (`subscription`, full wall `duration_ms`):
/// request log lists all six sends with elapsed durations and statuses, while session sums,
/// daily stats, wall throughput, and quota attribution count only the single settled prompt.
#[tokio::test]
async fn five_parked_none_sends_and_one_settled_prompt_project_cleanly() {
    use std::collections::BTreeMap;

    use mixdog_ledger::quota::{QuotaHistoryOptions, QuotaSample, record_quota_samples};
    use mixdog_ledger::requests::RequestQuery;
    use mixdog_ledger::stats::UsageStatsOptions;

    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.sqlite");
    let base_ts: i64 = 1_797_300_000_000;
    let day = mixdog_js::time::local_fields(base_ts as f64).map(|f| format!("{:04}-{:02}-{:02}", f.year, f.month, f.day)).unwrap();

    let mut records: Vec<UsageRecord> = Vec::new();
    for (i, (status, attempts, elapsed)) in
        [("completed", 1, 8_000), ("retried", 2, 12_000), ("completed", 1, 9_500), ("substituted", 1, 7_000), ("completed", 1, 11_500)].into_iter().enumerate()
    {
        records.push(
            serde_json::from_value(serde_json::json!({
                "id": format!("parked-{i}"),
                "ts": base_ts + ((i as i64) + 1) * 10_000,
                "day": day,
                "provider": "acp-antigravity",
                "model": "gemini-4-neon",
                "kind": "oauth",
                "sessionId": "sess-acp",
                "sourceType": "user",
                "input": 0,
                "output": 0,
                "cacheRead": 0,
                "cacheWrite": 0,
                "costUsd": null,
                "costSource": "none",
                "origin": "live",
                "account": "acct-1",
                "durationMs": 0,
                "elapsedMs": elapsed,
                "status": status,
                "attempts": attempts,
            }))
            .unwrap(),
        );
    }
    // Settled prompt spanning [base_ts, base_ts + 60_000]: crosses a quota reading at base_ts + 30_000.
    records.push(
        serde_json::from_value(serde_json::json!({
            "id": "settled-0",
            "ts": base_ts + 60_000,
            "day": day,
            "provider": "acp-antigravity",
            "model": "gemini-4-neon",
            "kind": "oauth",
            "sessionId": "sess-acp",
            "sourceType": "user",
            "input": 20_000,
            "output": 6_000,
            "cacheRead": 180_000,
            "cacheWrite": 0,
            "costUsd": 0.42,
            "costSource": "subscription",
            "origin": "live",
            "account": "acct-1",
            "durationMs": 60_000,
            "elapsedMs": 0,
            "status": "completed",
            "attempts": 1,
        }))
        .unwrap(),
    );

    {
        let mut conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        prepare(&mut conn).unwrap();
        append_batch(&mut conn, &records).unwrap();
        let reset = base_ts + 5 * 3_600_000;
        let sample = |ts, used_pct| mixdog_ledger::quota::QuotaReading {
            provider: "acp-antigravity".into(),
            account: "acct-1".into(),
            label: "5H".into(),
            rolling: false,
            sample: QuotaSample { ts, used_pct, reset_at: Some(reset) },
        };
        record_quota_samples(&mut conn, &[sample(base_ts, 0.0), sample(base_ts + 30_000, 2.0), sample(base_ts + 90_000, 5.0)]).unwrap();
    }

    let writer = UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).unwrap();
    writer.sums_built().await.unwrap();
    let reader = UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io);

    // 1. Request log exposes all 6 sends; parked sends show null tokens/cost and their elapsedMs.
    let page = reader.requests_page(RequestQuery { from_ms: 0, to_ms: base_ts + 120_000, limit: 20, ..RequestQuery::default() }).await.unwrap();
    let rows = page["requests"].as_array().unwrap();
    assert_eq!(rows.len(), 6, "all 5 parked sends + 1 settled send appear in request log");
    let parked_rows: Vec<&serde_json::Value> = rows.iter().filter(|r| r["costSource"] == "none").collect();
    assert_eq!(parked_rows.len(), 5);
    for parked in &parked_rows {
        assert!(parked["input"].is_null() && parked["output"].is_null() && parked["costUsd"].is_null(), "{parked}");
        assert!(parked["durationMs"].as_f64().unwrap() >= 7_000.0, "{parked}");
    }
    assert!(parked_rows.iter().any(|r| r["status"] == "retried" && r["attempts"] == 2));
    assert!(parked_rows.iter().any(|r| r["status"] == "substituted"));

    // 2. Session sums count exactly 1 turn, exact cache hit rate (90%), exact wall throughput (100 tok/s).
    let usage = reader.session_usage(vec!["sess-acp".into()], vec![]).await.unwrap();
    assert_eq!(usage["turns"], 1);
    assert_eq!(usage["unmeasuredTurns"], 0);
    assert_eq!(usage["input"], 20_000);
    assert_eq!(usage["cacheRead"], 180_000);
    assert_eq!(usage["output"], 6_000);
    assert_eq!(usage["speedOutput"], 6_000);
    assert_eq!(usage["speedMs"], 60_000);
    let snap = session_usage_snapshot(&usage);
    assert_eq!(snap["turns"], 1);
    assert_eq!(snap["cacheHitRate"].as_f64(), Some(0.9));
    assert_eq!(snap["outputTokensPerSecond"].as_f64(), Some(100.0));
    assert_eq!(snap["costUsd"].as_f64(), Some(0.42));

    // 3. Daily stats count 1 turn, full cost coverage, no duplicate duration.
    let stats = reader.usage_stats(UsageStatsOptions { days: serde_json::json!(7), ..UsageStatsOptions::default() }, base_ts + 120_000).await.unwrap();
    assert_eq!(stats["totals"]["turns"], 1);
    assert_eq!(stats["totals"]["unmeasuredTurns"], 0);
    assert_eq!(stats["totals"]["avgDurationMs"].as_f64(), Some(60_000.0));
    assert_eq!(stats["totals"]["costCoverage"].as_f64(), Some(1.0));
    assert_eq!(stats["totals"]["cacheHitRate"].as_f64(), Some(0.9));

    // 4. Quota history attributes across the [base_ts, base_ts + 60_000] span without parked turns.
    let quota = reader
        .quota_history(
            QuotaHistoryOptions {
                provider: Some("acp-antigravity".into()),
                account: Some("acct-1".into()),
                window: Some("5H".into()),
                ..QuotaHistoryOptions::default()
            },
            BTreeMap::new(),
            base_ts + 120_000,
        )
        .await
        .unwrap();
    assert_eq!(quota["summary"]["consumed"].as_f64(), Some(5.0), "{quota}");
    assert_eq!(quota["summary"]["unattributed"].as_f64(), Some(0.0), "{quota}");

    // 5. Ledger repair reattributing the provider preserves `cost_source = "none"` and null cost on parked rows.
    let conn = Connection::open(&path).unwrap();
    let repair_opts = mixdog_ledger::repair::RepairOptions {
        through_ts: base_ts + 120_000,
        only_unpriced: false,
        provider_overrides: BTreeMap::from([("acp-antigravity".into(), "acp-antigravity-v2".into())]),
        since_ts: None,
        appended_after: None,
    };
    let candidates = mixdog_ledger::repair::select_candidates(&conn, &repair_opts).unwrap();
    let (report, changes) =
        mixdog_ledger::repair::plan_repair(candidates, &repair_opts, &mut |_| Ok(mixdog_ledger::repair::Priced { cost_usd: Some(0.5), rates: None })).unwrap();
    assert_eq!(report.reattributed, 6);
    assert_eq!(report.repriced, 0);
    assert_eq!(report.still_unpriced, 0);
    let none_changes: Vec<_> = changes.iter().filter(|c| serde_json::from_str::<serde_json::Value>(&c.encoded).unwrap()[4] == "none").collect();
    assert_eq!(none_changes.len(), 5, "all 5 parked sends keep cost_source=none after provider move");
    assert!(none_changes.iter().all(|c| c.cost.is_none()));
    drop(conn);
}
