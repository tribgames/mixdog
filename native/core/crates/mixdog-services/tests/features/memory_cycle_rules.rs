//! The cycle's rules that need no database, beyond the interval and reply rules of `memory_cycles`: coalescing limits, the plan a config
//! makes, the sql fragments, packing sessions into windows, merging two runs, the prompt and quality record of a chunk, cutting a row
//! that is too long, and the chunk generator against a scripted classifier.

use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_services::memory::cycles::quality::{
    Generation, Row, assess_chunk_quality, build_cycle1_chunk_prompt, chunk_source_text, generate_cycle1_chunks, make_chunk_quality, partition_cycle1_rows,
    split_cycle1_row,
};
use mixdog_services::memory::cycles::rows::{PlanOptions, cycle1_row_due_sql, cycle1_unchunked_sql, resolve_cycle1_plan, select_root_id};
use mixdog_services::memory::cycles::{Cycle1Llm, Cycle1Request};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn row(id: i64, ts: i64, session: &str, content: &str) -> Row {
    Row { id, ts, role: Some("user".into()), content: content.to_owned(), session_id: Some(session.to_owned()), project_id: None, element: None }
}

// ---- the plan and the sql ----

#[test]
fn a_caller_deadline_shortens_the_timeout_but_never_below_five_seconds() {
    let with = |deadline: f64| resolve_cycle1_plan(&json!({}), &PlanOptions { caller_deadline_ms: Some(deadline), ..PlanOptions::default() }, None).timeout;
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

// ---- windows ----

fn session(name: &str, first: i64, count: i64) -> (String, Vec<Row>) {
    (name.to_owned(), (first..first + count).map(|id| row(id, id, name, "x")).collect())
}

#[test]
fn rows_are_cut_into_packets_by_count_and_by_the_source_budget() {
    let rows: Vec<Row> = (1..=5).map(|id| row(id, id, "s", "x")).collect();
    assert_eq!(partition_cycle1_rows(&rows, 13_952.0, 2).iter().map(Vec::len).collect::<Vec<_>>(), [2, 2, 1]);
    assert_eq!(partition_cycle1_rows(&rows, 1.0, 50).iter().map(Vec::len).collect::<Vec<_>>(), [1, 1, 1, 1, 1], "a row too big to share a packet goes alone");
    assert!(partition_cycle1_rows(&[], 13_952.0, 50).is_empty());
}

// ---- the chunk's prompt and quality record ----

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
    assert_eq!(record["sourceHash"].as_str().unwrap().len(), 64);
    assert_eq!(record["summaryHash"], make_chunk_quality("요약", &members(), 0)["summaryHash"], "the summary is trimmed first");
    assert_eq!(
        record["sourceHash"],
        make_chunk_quality("요약", &[members()[1].clone(), members()[0].clone()], 0)["sourceHash"],
        "the order of the members does not matter"
    );
    let mut changed = members();
    changed[0].content.push('다');
    assert_ne!(record["sourceHash"], make_chunk_quality("요약", &changed, 0)["sourceHash"]);
    assert!(record["sourceTokens"].as_u64().unwrap() > record["summaryTokens"].as_u64().unwrap());
}

#[test]
fn a_root_is_usable_while_its_summary_is_shorter_and_its_record_still_matches_its_source() {
    let record = make_chunk_quality("요약", &members(), 5);
    let ok = assess_chunk_quality("요약", Some(&record), &members());
    assert!(ok.usable && ok.reasons.is_empty() && ok.shorter, "{ok:?}");
    assert_eq!(ok.provenance, "structural");
    let legacy = assess_chunk_quality("요약", None, &members());
    assert!(legacy.usable);
    assert_eq!(legacy.provenance, "legacy");
    assert_eq!(assess_chunk_quality("요약", Some(&Value::Null), &members()).provenance, "legacy");
}

// ---- cutting a long row ----

#[test]
fn a_row_that_fits_stays_whole_and_a_longer_one_is_cut_into_fragments_that_fit_and_rejoin_to_it() {
    let short = row(1, 1, "s", "hello");
    assert_eq!(split_cycle1_row(&short, 13_952.0).unwrap(), [short.clone()]);
    let budget = 300.0;
    let long = row(2, 2, "s", &"가나다라 ".repeat(200));
    let fragments = split_cycle1_row(&long, budget).unwrap();
    assert!(fragments.len() > 1);
    assert_eq!(fragments.iter().map(|f| f.content.as_str()).collect::<String>(), long.content);
    for fragment in &fragments {
        assert!(mixdog_js::token_estimate::estimate_tokens(&chunk_source_text(std::slice::from_ref(fragment))) as f64 <= budget);
        assert_eq!((fragment.id, fragment.ts), (2, 2), "a fragment keeps the row's identity");
    }
}

#[test]
fn a_cut_never_lands_inside_a_surrogate_pair() {
    let long = row(3, 3, "s", &"😀".repeat(300));
    let fragments = split_cycle1_row(&long, 200.0).unwrap();
    assert!(fragments.len() > 1);
    assert_eq!(fragments.iter().map(|f| f.content.as_str()).collect::<String>(), long.content);
    assert!(fragments.iter().all(|f| !f.content.contains('\u{fffd}')));
}

#[test]
fn a_row_whose_metadata_alone_exceeds_the_budget_cannot_be_cut() {
    assert_eq!(split_cycle1_row(&row(1, 1, "s", "text"), 1.0).unwrap_err(), "cycle1 row metadata exceeds source token budget");
}

// ---- the chunk generator ----

struct Scripted {
    replies: Vec<Result<String, String>>,
    prompts: Mutex<Vec<String>>,
}

impl Scripted {
    fn new(replies: &[Result<&str, &str>]) -> Self {
        Self { replies: replies.iter().map(|r| r.map(str::to_owned).map_err(str::to_owned)).collect(), prompts: Mutex::default() }
    }
}

#[async_trait]
impl Cycle1Llm for Scripted {
    async fn call(&self, _: &Cycle1Request, _: &CancellationToken, prompt: &str) -> Result<String, String> {
        let mut prompts = self.prompts.lock().unwrap();
        let reply = self.replies[prompts.len().min(self.replies.len() - 1)].clone();
        prompts.push(prompt.to_owned());
        reply
    }
}

const NOW: i64 = 1_800_000_000_000;

async fn generate(llm: &Scripted, rows: &[Row]) -> mixdog_services::memory::cycles::quality::Generated {
    let request = Cycle1Request { preset: None, timeout_ms: 1000.0 };
    let cancel = CancellationToken::new();
    let now = || NOW;
    generate_cycle1_chunks(rows, &Generation { llm, request: &request, cancel: &cancel, input_token_budget: 16_000.0, now: &now }).await.unwrap()
}

fn source() -> Vec<Row> {
    vec![row(1, 1, "s", &"가".repeat(40)), row(2, 2, "s", &"나".repeat(40))]
}

#[tokio::test]
async fn no_rows_or_too_little_text_is_left_raw_without_asking_the_classifier() {
    let llm = Scripted::new(&[Ok("1|t|fact|x")]);
    assert!(generate(&llm, &[]).await.chunks.is_empty());
    let small = [row(1, 1, "s", "hi")];
    let got = generate(&llm, &small).await;
    assert_eq!((got.chunks.len(), got.raw_row_ids, got.stats.grouping_calls), (0, vec![1], 0));
    assert!(llm.prompts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_accepted_grouping_becomes_a_chunk_with_its_members_and_a_record_stamped_by_the_clock() {
    let llm = Scripted::new(&[Ok("1-2|topic|Decision|요약")]);
    let got = generate(&llm, &source()).await;
    assert_eq!(got.chunks.len(), 1);
    let chunk = &got.chunks[0];
    assert_eq!((chunk.element.as_str(), chunk.category.as_str(), chunk.summary.as_str(), chunk.idx_list.clone()), ("topic", "decision", "요약", vec![1, 2]));
    assert_eq!(chunk.members.iter().map(|m| m.id).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(chunk.quality["verifiedAt"], NOW);
    assert!(got.raw_row_ids.is_empty() && got.invalid_chunks.is_empty());
    assert_eq!((got.stats.grouping_calls, got.stats.retries), (1, 0));
    assert_eq!(llm.prompts.lock().unwrap()[0], build_cycle1_chunk_prompt(&source(), false));
}

#[tokio::test]
async fn rows_the_reply_does_not_place_stay_raw_and_a_bad_line_is_reported() {
    let llm = Scripted::new(&[Ok("1|topic|fact|요약\nnot a line")]);
    let got = generate(&llm, &source()).await;
    assert_eq!(got.chunks.len(), 1);
    assert_eq!(got.raw_row_ids, [2]);
    assert_eq!(got.invalid_chunks.iter().map(|c| c.reason.as_str()).collect::<Vec<_>>(), ["invalid_line_format"]);
}

#[tokio::test]
async fn a_failed_call_is_recorded_with_its_message_and_the_rows_stay_raw() {
    let llm = Scripted::new(&[Err("provider down")]);
    let got = generate(&llm, &source()).await;
    assert!(got.chunks.is_empty());
    assert_eq!(got.raw_row_ids, [1, 2]);
    assert_eq!((got.invalid_chunks[0].reason.as_str(), got.invalid_chunks[0].error.as_deref()), ("llm_error", Some("provider down")));
}

#[tokio::test]
async fn a_summary_longer_than_its_rows_gets_one_rewrite_and_the_shorter_one_is_kept() {
    let longer = format!("1-2|topic|fact|{}", "다".repeat(200));
    let llm = Scripted::new(&[Ok(&longer), Ok("1-2|topic|fact|짧은 요약")]);
    let got = generate(&llm, &source()).await;
    assert_eq!(got.stats.retries, 1);
    assert_eq!(got.chunks.len(), 1);
    assert_eq!(got.chunks[0].summary, "짧은 요약");
    let prompts = llm.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[1].starts_with("Rewrite: the previous summary"));
}

#[tokio::test]
async fn a_rewrite_that_is_still_longer_leaves_the_rows_raw() {
    let longer = format!("1-2|topic|fact|{}", "다".repeat(200));
    let llm = Scripted::new(&[Ok(&longer)]);
    let got = generate(&llm, &source()).await;
    assert!(got.chunks.is_empty());
    assert_eq!(got.raw_row_ids, [1, 2]);
    assert_eq!(llm.prompts.lock().unwrap().len(), 2, "one rewrite, then stop");
}

#[tokio::test]
async fn a_cancelled_generation_is_cancelled_and_a_budget_under_4096_is_refused() {
    let llm = Scripted::new(&[Ok("1-2|topic|fact|요약")]);
    let request = Cycle1Request { preset: None, timeout_ms: 1000.0 };
    let now = || NOW;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let rows = source();
    assert!(
        generate_cycle1_chunks(&rows, &Generation { llm: &llm, request: &request, cancel: &cancel, input_token_budget: 16_000.0, now: &now }).await.is_err()
    );
    assert!(llm.prompts.lock().unwrap().is_empty(), "nothing is sent once cancelled");
    let live = CancellationToken::new();
    assert!(generate_cycle1_chunks(&rows, &Generation { llm: &llm, request: &request, cancel: &live, input_token_budget: 100.0, now: &now }).await.is_err());
}
