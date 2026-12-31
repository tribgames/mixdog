//! The cycle's rules that need no database: the plan a config makes, the sql fragments, the stretches of the rows a run reads, and
//! the quality record of a recap.

use mixdog_services::memory::cycles::quality::{Row, make_chunk_quality};
use mixdog_services::memory::cycles::rows::{Fetched, cycle1_row_due_sql, cycle1_unchunked_sql, resolve_cycle1_plan, select_root_id, stretches, taken};
use serde_json::json;

fn row(id: i64, ts: i64, session: &str, content: &str) -> Row {
    Row { id, ts, role: Some("user".into()), content: content.to_owned(), session_id: Some(session.to_owned()), project_id: None }
}

// ---- the plan and the sql ----

#[test]
fn a_caller_deadline_shortens_the_timeout_but_never_below_five_seconds() {
    let with = |deadline: f64| resolve_cycle1_plan(&json!({}), Some(deadline), None).timeout;
    assert_eq!(with(60_000.0), 59_000.0);
    assert_eq!(with(3_000.0), 5_000.0);
    assert_eq!(with(900_000.0), 180_000.0, "a long deadline leaves the configured timeout");
}

#[test]
fn a_row_is_due_when_never_reviewed_or_after_a_cooldown_that_doubles_with_each_miss() {
    let cooldown = "LEAST(2592000000::bigint, 3600000::bigint * (1::bigint << LEAST(GREATEST(COALESCE(error_count, 0) - 1, 0), 10)))";
    assert_eq!(cycle1_row_due_sql("$1", ""), format!("(reviewed_at IS NULL OR reviewed_at < $1::bigint - {cooldown})"));
    assert!(cycle1_row_due_sql("$2", "e").starts_with("(e.reviewed_at IS NULL OR e.reviewed_at < $2::bigint - "));
    assert!(cycle1_row_due_sql("$2", "e").contains("COALESCE(e.error_count, 0)"));
    assert_eq!(cycle1_unchunked_sql(""), "chunk_root IS NULL AND session_id IS NOT NULL AND NULLIF(btrim(session_id), '') IS NOT NULL");
    assert_eq!(cycle1_unchunked_sql("e"), "e.chunk_root IS NULL AND e.session_id IS NOT NULL AND NULLIF(btrim(e.session_id), '') IS NOT NULL");
}

#[test]
fn the_root_of_a_chunk_is_its_earliest_member_with_the_smallest_id_among_equals() {
    assert_eq!(select_root_id(&[row(5, 300, "s", "a"), row(9, 100, "s", "b"), row(7, 100, "s", "c")]), Some(7));
    assert_eq!(select_root_id(&[]), None);
}

// ---- stretches ----

fn fetched(id: i64, role: &str, tokens: usize, due: bool) -> Fetched {
    Fetched { row: Row { role: Some(role.into()), ..row(id, id, "s", &"two one ".repeat(tokens / 2)) }, item: None, due }
}

#[test]
fn a_stretch_never_crosses_a_row_that_is_not_due_and_an_unfinished_last_one_waits() {
    let rows = [
        fetched(1, "assistant", 900, false),
        fetched(2, "user", 700, true),
        fetched(3, "assistant", 700, true),
        fetched(4, "user", 100, false),
        fetched(5, "user", 700, true),
    ];
    assert_eq!(stretches(&rows, 100), [1..3, 4..5]);
    assert_eq!(stretches(&rows, rows.len()), vec![1..3], "more rows are due than were fetched");
    assert_eq!(stretches(&rows[..3], 3), vec![1..3], "the only stretch goes even so");
}

#[test]
fn a_run_takes_two_hundred_rows_in_all_of_the_newest_sessions_and_of_the_one_that_waited_longest() {
    let session =
        |count: i64, tokens: usize| (0..count).map(|id| fetched(id, if id % 2 == 0 { "user" } else { "assistant" }, tokens, true)).collect::<Vec<_>>();
    let took = |sessions: &[Vec<Fetched>]| {
        let cut: Vec<_> = sessions.iter().map(|rows| (rows.as_slice(), stretches(rows, 10_000))).collect();
        let work = taken(&cut);
        let place = |rows: &[Fetched]| sessions.iter().position(|session| std::ptr::eq(session.as_slice(), rows)).unwrap();
        work.iter().map(|(rows, stretch)| (place(rows), stretch.len())).collect::<Vec<_>>()
    };
    let rows = |work: &[(usize, usize)]| work.iter().map(|(_, rows)| rows).sum::<usize>();
    // Stretches of 60 rows each.
    let many: Vec<_> = (0..6).map(|_| session(120, 20)).collect();
    let work = took(&many);
    assert_eq!(work.iter().map(|(session, _)| *session).collect::<Vec<_>>(), [0, 1, 2]);
    assert!(rows(&work) <= 200);
    let short: Vec<_> = (0..6).map(|_| session(30, 20)).collect();
    assert_eq!(took(&short).iter().map(|(session, _)| *session).collect::<Vec<_>>(), [0, 1, 2, 5, 3, 4]);
    // Long rows end it sooner; one that alone is longer than all of a run still gets one.
    assert!(rows(&took(&[session(200, 1400)])) <= 40);
    assert_eq!(took(&[session(2, 60_000)]), [(0, 1)]);
    let plan = resolve_cycle1_plan(&json!({"batch_size": 5000}), None, None);
    assert_eq!(plan.rows_per_session, 200.0);
}

// ---- the quality record ----

fn members() -> Vec<Row> {
    vec![row(10, 1, "s", &"가".repeat(80)), row(9, 2, "s", &"나".repeat(80))]
}

#[test]
fn a_quality_record_names_its_members_sorted_as_text_and_hashes_source_and_summary() {
    let record = make_chunk_quality("  요약  ", &members(), 1_800_000_000_000);
    assert_eq!(record["version"], 1);
    assert_eq!(record["verification"], "structural");
    assert_eq!(record["memberIds"], json!(["10", "9"]), "sorted as strings, as JavaScript sorts them");
    assert_eq!(record["verifiedAt"], 1_800_000_000_000_i64);
    // The SHA-256 of what Node's JSON.stringify writes of these rows: 1.5.10 checks a record against its own.
    let mut odd = Row { role: None, session_id: None, ..row(10, 1, "", "q\"\\/ \u{8}\u{c}\n\r\t\u{1}\u{1f}\u{7f} \u{2028}\u{2029} 가😀") };
    let known = "cc43bd37429266dfb5c0d1bd9aee242407619123c4b338711dc95bb98ce3d096";
    assert_eq!(make_chunk_quality("", &[odd.clone(), row(9, 2, "s", "나")], 0)["sourceHash"], known);
    odd.content.push('.');
    assert_ne!(make_chunk_quality("", &[odd, row(9, 2, "s", "나")], 0)["sourceHash"], known);
    assert_eq!(record["summaryHash"], make_chunk_quality("요약", &members(), 0)["summaryHash"], "the summary is trimmed first");
    assert_eq!(
        record["sourceHash"],
        make_chunk_quality("요약", &[members()[1].clone(), members()[0].clone()], 0)["sourceHash"],
        "the order of the members does not matter"
    );
    assert!(record["sourceTokens"].as_u64().unwrap() > record["summaryTokens"].as_u64().unwrap());
}
