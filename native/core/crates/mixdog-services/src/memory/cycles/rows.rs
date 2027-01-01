//! `cycle1/cycle1-plan.mjs` and `cycle1/cycle1-rows.mjs`: the bounds of one run, the `entries`
//! rows it reads and marks, and the stretches it has recapped.

use std::ops::Range;

use mixdog_agent::compact::recap::{PART_TOKENS, RecapRow, cut, tokens};
use mixdog_js::{js_trim, to_number, value_to_string};
use serde_json::Value;

use super::log;
use super::quality::Row;
use crate::memory::error::Result;
use crate::memory::pg::db::Db;

const MIN_BATCH: f64 = 3.0;
const SESSION_CAP: f64 = 10.0;
/// The recaps written at the same time.
const CONCURRENCY: f64 = 4.0;
/// What one run takes in all: the rows and the source tokens. The rest of a backlog is left to the runs after it.
const RUN_ROWS: usize = 200;
const RUN_TOKENS: u64 = 4 * PART_TOKENS;
const OMITTED_COOLDOWN_MS: i64 = 60 * 60 * 1000;
const OMITTED_COOLDOWN_MAX_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// A session is chunked only after it has been quiet this long.
const SESSION_QUIET_MS: f64 = 15.0 * 60.0 * 1000.0;
/// A session that never pauses is drained once its oldest pending row has waited this long.
const SESSION_FORCE_AGE_MS: f64 = 2.0 * 60.0 * 60.0 * 1000.0;

/// `Math.max`/`Math.min`: NaN wins, unlike `f64::max`.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) }
}

fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) }
}

/// `Number(first non-nullish of the values ?? fallback)`.
fn number_of(values: &[Option<&Value>], fallback: f64) -> f64 {
    values.iter().flatten().find(|v| !v.is_null()).map_or(fallback, |v| to_number(v))
}

use mixdog_js::truthy_number as truthy;

#[derive(Clone, Debug)]
pub struct Plan {
    pub rows_per_session: f64,
    pub min_batch: f64,
    pub session_cap: f64,
    pub backfill_cap: f64,
    pub session_quiet_ms: f64,
    pub session_force_age_ms: f64,
    pub only_session_id: String,
    pub preset: Option<Value>,
    pub timeout: f64,
    pub concurrency: f64,
    /// Takes the rows that got no recap at once, their cooldown and their session's quiet time aside.
    pub retry_failed: bool,
}
impl Plan {
    /// The time the cooldowns are read at: for a retry, one by which every cooldown is over.
    pub fn due_at(&self, now: i64) -> i64 {
        if self.retry_failed { now + OMITTED_COOLDOWN_MAX_MS + 1 } else { now }
    }
}

/// `resolveCycle1Plan`; `default_preset` is `resolveMaintenancePreset('memory')`.
pub fn resolve_cycle1_plan(config: &Value, caller_deadline_ms: Option<f64>, default_preset: Option<Value>) -> Plan {
    let c = |key: &str| config.get(key);
    let nested = |key: &str| config.get("cycle1").and_then(|n| n.get(key));
    let batch_size = js_max(1.0, number_of(&[c("batch_size")], 100.0));
    let per_session = number_of(&[c("rows_per_session"), c("rowsPerSession"), c("max_rows_per_session"), c("maxRowsPerSession")], batch_size);
    let rows_per_session = js_min(RUN_ROWS as f64, js_max(1.0, if truthy(per_session) { per_session } else { batch_size }));
    let min_batch = js_max(1.0, number_of(&[c("min_batch"), nested("min_batch")], MIN_BATCH));
    let session_cap = js_max(1.0, number_of(&[c("session_cap"), nested("session_cap")], SESSION_CAP));
    let backfill_cap = js_min(js_max(1.0, (session_cap / 3.0).floor()), js_max(1.0, session_cap - 1.0));
    let caller_deadline = caller_deadline_ms.unwrap_or(0.0);
    let base_timeout = number_of(&[c("timeout"), nested("timeout")], 180_000.0);
    let concurrency = js_min(CONCURRENCY, js_max(1.0, number_of(&[c("cycle1_concurrency"), c("concurrency")], CONCURRENCY)));
    let ms = |keys: [Option<&Value>; 2], fallback: f64| {
        let n = number_of(&keys, fallback);
        js_max(0.0, if truthy(n) { n } else { 0.0 })
    };
    Plan {
        rows_per_session,
        min_batch,
        session_cap,
        backfill_cap,
        session_quiet_ms: ms([c("session_quiet_ms"), c("sessionQuietMs")], SESSION_QUIET_MS),
        session_force_age_ms: ms([c("session_force_age_ms"), c("sessionForceAgeMs")], SESSION_FORCE_AGE_MS),
        only_session_id: js_trim(&match c("session_id").filter(|v| !v.is_null()).or(c("sessionId")).filter(|v| !v.is_null()) {
            Some(v) => value_to_string(v),
            None => String::new(),
        })
        .to_owned(),
        preset: default_preset,
        timeout: if caller_deadline > 0.0 { js_min(base_timeout, js_max(5000.0, caller_deadline - 1000.0)) } else { base_timeout },
        concurrency,
        retry_failed: false,
    }
}

fn omitted_max_doublings() -> i64 {
    ((OMITTED_COOLDOWN_MAX_MS as f64 / OMITTED_COOLDOWN_MS as f64).log2()).ceil() as i64
}

/// `cycle1RowDueSql`: "this unchunked row may be sent now" - never reviewed, or its cooldown
/// (doubling with each miss counted in `error_count`) has passed.
pub fn cycle1_row_due_sql(now_param: &str, alias: &str) -> String {
    let c = if alias.is_empty() { String::new() } else { format!("{alias}.") };
    let doublings = format!("LEAST(GREATEST(COALESCE({c}error_count, 0) - 1, 0), {})", omitted_max_doublings());
    let cooldown = format!("LEAST({OMITTED_COOLDOWN_MAX_MS}::bigint, {OMITTED_COOLDOWN_MS}::bigint * (1::bigint << {doublings}))");
    format!("({c}reviewed_at IS NULL OR {c}reviewed_at < {now_param}::bigint - {cooldown})")
}

/// `cycle1UnchunkedSql`: an unchunked row that belongs to a session.
pub fn cycle1_unchunked_sql(alias: &str) -> String {
    let c = if alias.is_empty() { String::new() } else { format!("{alias}.") };
    format!("{c}chunk_root IS NULL AND {c}session_id IS NOT NULL AND NULLIF(btrim({c}session_id), '') IS NOT NULL")
}

pub fn row_of(row: &tokio_postgres::Row) -> Row {
    Row {
        id: row.get("id"),
        ts: row.get("ts"),
        role: row.get("role"),
        content: row.get("content"),
        session_id: row.get("session_id"),
        project_id: row.get("project_id"),
    }
}

/// `markTerminalRows`: sets rows without any text aside.
pub async fn mark_terminal_rows(db: &Db, ids: &[i64], now: i64) {
    let updated = db
        .execute(
            "UPDATE entries
       SET chunk_root = id,
           is_root = 0,
           status = 'archived',
           reviewed_at = COALESCE(reviewed_at, $2)
       WHERE id = ANY($1::bigint[])
         AND chunk_root IS NULL
         AND is_root = 0",
            &[&ids, &now],
        )
        .await;
    if let Err(error) = updated {
        log(&format!("[cycle1] prefilter sentinel update failed: {}\n", error.message()));
    }
}

/// `markOmittedRows`: the rows stay pending and are due again after a cooldown, which lengthens only by a miss the
/// model produced (`answered`).
pub async fn mark_left_pending(db: &Db, ids: &[i64], answered: bool, now: i64) {
    let missed = i32::from(answered);
    let updated = db
        .execute(
            "UPDATE entries
       SET reviewed_at = $2,
           error_count = COALESCE(error_count, 0) + $3::int
       WHERE id = ANY($1::bigint[])
         AND chunk_root IS NULL
         AND is_root = 0",
            &[&ids, &now, &missed],
        )
        .await;
    if let Err(error) = updated {
        log(&format!("[cycle1] pending retry update failed: {}\n", error.message()));
    }
}

/// `selectRootId`: the earliest member, ties broken by the smallest id.
pub fn select_root_id(members: &[Row]) -> Option<i64> {
    members.iter().min_by_key(|m| (m.ts, m.id)).map(|m| m.id)
}

async fn count_unchunked(db: &Db, due_at: Option<i64>) -> Option<i64> {
    let mut sql = format!("SELECT COUNT(*) AS c FROM entries WHERE {}", cycle1_unchunked_sql(""));
    let rows = match due_at {
        Some(now) => {
            sql.push_str(&format!("\n         AND {}", cycle1_row_due_sql("$1", "")));
            db.query(sql.as_str(), &[&now]).await
        }
        None => db.query(sql.as_str(), &[]).await,
    };
    rows.ok().and_then(|rows| rows.first().map(|r| r.get::<_, i64>(0)))
}

/// `countPendingRows`: unchunked rows due now; `None` when the count failed.
pub async fn count_pending_rows(db: &Db, now: i64) -> Option<i64> {
    count_unchunked(db, Some(now)).await
}

/// `countRawUnchunkedRows`.
pub async fn count_raw_unchunked_rows(db: &Db) -> Option<i64> {
    count_unchunked(db, None).await
}

/// A row of a selected session: one that is due, or the one right before a due one, which is no part of a stretch.
#[derive(Clone, Debug, PartialEq)]
pub struct Fetched {
    pub row: Row,
    pub item: Option<String>,
    pub due: bool,
}

/// `fetchCycle1Rows`: recency-first sessions plus the starved backfill slice, then the oldest due rows per selected
/// session in the conversation's order, each run of them behind the row before it. The sessions `left_out` take no place.
pub async fn fetch_cycle1_rows(db: &Db, plan: &Plan, now: i64, left_out: &[String]) -> Result<Vec<Fetched>> {
    let (session_cap, per_session, backfill) = (plan.session_cap as i32, plan.rows_per_session as i64, plan.backfill_cap as i32);
    let only = !plan.only_session_id.is_empty();
    let session_filter = if only { "AND session_id = $4" } else { "" };
    let backfill_param = if only { "$5" } else { "$4" };
    let left_out_param = if only { "$6" } else { "$7" };
    let (quiet_cut, force_cut) = (now - plan.session_quiet_ms as i64, now - plan.session_force_age_ms as i64);
    let missed = if plan.retry_failed {
        format!(
            "\n          OR EXISTS (\n            SELECT 1 FROM entries missed\n            WHERE missed.session_id = eligible_sessions.session_id AND missed.reviewed_at IS NOT NULL AND {}\n          )",
            cycle1_unchunked_sql("missed")
        )
    } else {
        String::new()
    };
    let due_sql = if only {
        String::new()
    } else {
        let at = 5;
        format!(
            "WHERE oldest_ts <= ${}\n          OR NOT EXISTS (\n            SELECT 1 FROM entries active\n            WHERE active.session_id = eligible_sessions.session_id AND active.ts > ${}\n          ){missed}",
            at + 1,
            at
        )
    };
    let due_at = plan.due_at(now);
    let sql = format!(
        "WITH eligible_sessions AS (
       SELECT session_id, MAX(ts) AS latest_ts, MAX(id) AS latest_id, MIN(ts) AS oldest_ts
       FROM entries
       WHERE {unchunked}
         AND {due}
         AND session_id <> ALL({left_out_param}::text[])
         {session_filter}
       GROUP BY session_id
     ), due_sessions AS (
       SELECT session_id, latest_ts, latest_id FROM eligible_sessions
       {due_sql}
     ), recent_sessions AS (
       SELECT session_id, latest_ts, latest_id FROM due_sessions
       ORDER BY latest_ts DESC, latest_id DESC
       LIMIT GREATEST($1::int - {backfill_param}::int, 0)
     ), starved_sessions AS (
       SELECT session_id, latest_ts, latest_id FROM due_sessions
       ORDER BY latest_ts ASC, latest_id ASC
       LIMIT {backfill_param}::int
     ), selected_sessions AS (
       SELECT session_id, latest_ts, latest_id FROM recent_sessions
       UNION
       SELECT session_id, latest_ts, latest_id FROM starved_sessions
     ), placed AS (
       SELECT e.id, e.ts, e.session_id, s.latest_ts, s.latest_id, ({unchunked_e} AND {due_e}) AS due,
              LEAD({unchunked_e} AND {due_e}) OVER (PARTITION BY e.session_id ORDER BY e.ts, e.id) AS before_due
       FROM entries e
       JOIN selected_sessions s ON s.session_id = e.session_id
     ), ranked AS (
       SELECT *, ROW_NUMBER() OVER (PARTITION BY session_id ORDER BY ts, id) AS rn
       FROM placed
       WHERE due OR before_due
     )
     SELECT e.id, e.ts, e.role, e.content, e.session_id, e.project_id, e.item_id, r.due
     FROM ranked r
     JOIN entries e ON e.id = r.id
     WHERE r.rn <= $3
     ORDER BY r.latest_ts DESC, r.latest_id DESC, r.session_id, r.ts, r.id",
        unchunked = cycle1_unchunked_sql(""),
        due = cycle1_row_due_sql("$2", ""),
        unchunked_e = cycle1_unchunked_sql("e"),
        due_e = cycle1_row_due_sql("$2", "e"),
    );
    // Placeholders are positional: $1 cap, $2 now, $3 rows per session, then either the session
    // filter and the backfill ($4, $5) or the backfill and the quiet and force cut-offs ($4..$6), then the sessions left out.
    let rows = if only {
        db.query(sql.as_str(), &[&session_cap, &due_at, &per_session, &plan.only_session_id, &backfill, &left_out]).await?
    } else {
        db.query(sql.as_str(), &[&session_cap, &due_at, &per_session, &backfill, &quiet_cut, &force_cut, &left_out]).await?
    };
    Ok(rows.iter().map(|row| Fetched { row: row_of(row), item: row.get("item_id"), due: row.get("due") }).collect())
}

/// A row as a recap reads it.
pub fn recap_row(row: &Row) -> RecapRow {
    RecapRow { id: row.id.to_string(), user: row.role.as_deref() == Some("user"), text: row.content.clone(), ts_ms: row.ts }
}

/// The stretches of a session's fetched `rows`, each consecutive in the conversation. Of a session with more due rows than
/// the `limit` fetched, the last one may go on past them: it waits for the next run, unless it is all there is.
pub fn stretches(rows: &[Fetched], limit: usize) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < rows.len() {
        let (from, due) = (at, rows[at].due);
        while at < rows.len() && rows[at].due == due {
            at += 1;
        }
        if due {
            let run: Vec<RecapRow> = rows[from..at].iter().map(|fetched| recap_row(&fetched.row)).collect();
            out.extend(cut(&run).into_iter().map(|range| from + range.start..from + range.end));
        }
    }
    if rows.len() >= limit && out.len() > 1 {
        out.pop();
    }
    out
}

/// The stretches one run takes of `sessions`, given newest first with their stretches: one of each in turn, until the run is
/// full. Of more sessions than run at once the last, which has waited longest, comes among the first.
pub fn taken<'a>(sessions: &[(&'a [Fetched], Vec<Range<usize>>)]) -> Vec<(&'a [Fetched], Range<usize>)> {
    let mut turns: Vec<_> = sessions.iter().map(|(rows, stretches)| (*rows, stretches.iter())).collect();
    if turns.len() > CONCURRENCY as usize {
        let oldest = turns.remove(turns.len() - 1);
        turns.insert(CONCURRENCY as usize - 1, oldest);
    }
    let mut out = Vec::new();
    let (mut rows_taken, mut tokens_taken) = (0, 0);
    while !turns.is_empty() {
        turns.retain_mut(|(rows, stretches)| {
            let Some(stretch) = stretches.next() else { return false };
            let source: Vec<RecapRow> = rows[stretch.clone()].iter().map(|fetched| recap_row(&fetched.row)).collect();
            let (count, size) = (rows_taken + source.len(), tokens_taken + tokens(&source));
            // A message longer than a whole run's share still gets a run.
            if !out.is_empty() && (count > RUN_ROWS || size > RUN_TOKENS) {
                return false;
            }
            (rows_taken, tokens_taken) = (count, size);
            out.push((*rows, stretch.clone()));
            true
        });
    }
    out
}

/// Fetched `rows`, which stand together by session, as the sessions they are of.
pub fn by_session(rows: Vec<Fetched>) -> Vec<(String, Vec<Fetched>)> {
    let mut sessions: Vec<(String, Vec<Fetched>)> = Vec::new();
    for row in rows {
        let session = row.row.session_id.clone().unwrap_or_default();
        match sessions.last_mut() {
            Some((id, held)) if *id == session => held.push(row),
            _ => sessions.push((session, vec![row])),
        }
    }
    sessions
}
