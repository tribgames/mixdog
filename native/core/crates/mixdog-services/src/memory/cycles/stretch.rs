//! One stretch of a conversation recapped, and the commit of a recap, which the cycle and a compaction share.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use mixdog_agent::compact::recap::{RecapRow, RecapText, asks, joined, told, too_short, verbatim};
use mixdog_js::js_trim;
use tokio_util::sync::CancellationToken;

use super::log;
use super::quality::{Row, make_chunk_quality};
use super::requests::spawn_in;
use super::rows::{Fetched, Plan, mark_left_pending, mark_terminal_rows, recap_row, select_root_id};
use super::{Cycle1Llm, Cycle1Request, CycleEmbeddings};
use crate::memory::conversation::Conversations;
use crate::memory::error::{MemoryError, Result};
use crate::memory::ingest::NowMs;
use crate::memory::marked::mask_entries;
use crate::memory::pg::db::{Db, transaction};

/// What one stretch, or all of a run's, came to.
#[derive(Clone, Debug, Default)]
pub struct StretchResult {
    pub rows: usize,
    pub recaps: i64,
    pub members: i64,
    /// Stretches left pending.
    pub left: i64,
    pub calls: i64,
    pub retries: i64,
    /// Why each stretch left pending got no recap.
    pub invalid: Vec<&'static str>,
    pub failed_row_ids: Vec<i64>,
    pub prefiltered_row_ids: Vec<i64>,
}

impl StretchResult {
    pub(crate) fn add(&mut self, other: Self) {
        self.rows += other.rows;
        self.recaps += other.recaps;
        self.members += other.members;
        self.left += other.left;
        self.calls += other.calls;
        self.retries += other.retries;
        self.invalid.extend(other.invalid);
        self.failed_row_ids.extend(other.failed_row_ids);
        self.prefiltered_row_ids.extend(other.prefiltered_row_ids);
    }
}

/// Everything a recap's commit needs.
#[derive(Clone)]
pub struct RecapWriter {
    pub db: Db,
    pub embeddings: Arc<dyn CycleEmbeddings>,
    pub conversations: Arc<Conversations>,
    pub now: NowMs,
}

/// `inferChunkProjectId`: the one project every member carries, else none.
fn infer_chunk_project_id(members: &[Row]) -> Option<String> {
    let stored: HashSet<&String> = members.iter().filter_map(|m| m.project_id.as_ref()).collect();
    if stored.len() == 1 { stored.into_iter().next().cloned() } else { None }
}

impl RecapWriter {
    /// Whether `text` says a value marked in the session of `row`.
    fn exposes(&self, row: &Row, text: &str) -> bool {
        self.conversations.exposes(row.session_id.as_deref().unwrap_or_default(), text)
    }

    /// Stores `text` as the recap of `members`; false, with nothing written, when one of them is gone, has changed or belongs
    /// to a recap already, and when `text` says a value marked sensitive. The locks taken in the order of the ids make two writers of the same rows wait for each other.
    pub async fn commit(&self, members: &[Row], text: &RecapText, cancel: &CancellationToken) -> Result<bool> {
        let Some(root_id) = select_root_id(members) else { return Ok(false) };
        let exposed = || members.first().is_some_and(|row| self.exposes(row, &text.text) || self.exposes(row, &text.element));
        if exposed() {
            return Ok(false);
        }
        let ids: Vec<i64> = members.iter().map(|row| row.id).collect();
        let project_id = infer_chunk_project_id(members);
        let committed = transaction(&self.db, async |tx| {
            // A row that is its own chunk without being a root was set aside for want of text (1.5.10): it is free.
            let locked = tx
                .query(
                    "SELECT id, content, (chunk_root IS NULL OR (chunk_root = id AND is_root = 0)) AS free
       FROM entries WHERE id = ANY($1::bigint[]) ORDER BY id FOR UPDATE",
                    &[&ids],
                )
                .await?;
            let unchanged = locked.len() == members.len()
                && locked.iter().all(|row| {
                    let (id, content): (i64, &str) = (row.get("id"), row.get("content"));
                    row.get::<_, bool>("free") && members.iter().any(|member| member.id == id && member.content == content)
                });
            if !unchanged {
                return Ok(false);
            }
            let now = (self.now)();
            let quality = make_chunk_quality(&text.text, members, now);
            tx.execute(
                "UPDATE entries
       SET chunk_root = $1, is_root = 1, element = $2, category = $3, summary = $4,
           status = 'pending', project_id = $5,
           last_seen_at = $6, chunk_quality = $7::jsonb, duplicate_of = NULL
       WHERE id = $1",
                &[&root_id, &text.element, &text.category, &text.text, &project_id, &now, &quality],
            )
            .await?;
            let others: Vec<i64> = ids.iter().copied().filter(|&id| id != root_id).collect();
            if !others.is_empty() {
                tx.execute(
                    "UPDATE entries SET chunk_root = $1, project_id = $2, status = NULL WHERE id = ANY($3::bigint[])",
                    &[&root_id, &project_id, &others],
                )
                .await?;
            }
            Ok(true)
        })
        .await?;
        // Marked while it was being written: whoever masks the session's entries may have looked before the recap stood there.
        if committed && exposed() {
            let session = members[0].session_id.as_deref().unwrap_or_default();
            mask_entries(&self.db, session, &self.conversations.sensitive().spellings(session), &[]).await?;
            return Ok(false);
        }
        if committed {
            // Dense recall sees the root without waiting for the end-of-cycle flush.
            let (embeddings, cancel) = (Arc::clone(&self.embeddings), cancel.clone());
            let _embedding = spawn_in(self.db.scope(), "memory-cycle-root-embed", async move {
                if let Err(error) = embeddings.sync_root(root_id, &cancel).await {
                    log(&format!("[cycle1] realtime embed failed (root={root_id}): {error}\n"));
                }
            });
        }
        Ok(committed)
    }
}

/// What asking for a stretch's note came to.
enum Asked {
    Told(RecapText),
    /// Why there is none, and the error of a call that failed.
    Left(&'static str, Option<String>),
    /// A value was marked in the rows since they were read: the next run reads them masked.
    Marked,
}

/// Has `stretch` of `rows` written down. A reply that cannot be read is asked for once more, a message too long for one
/// request is read in parts. The calls are counted in `out`.
async fn asked(
    writer: &RecapWriter,
    llm: &dyn Cycle1Llm,
    plan: &Plan,
    rows: &[Fetched],
    stretch: &Range<usize>,
    cancel: &CancellationToken,
    out: &mut StretchResult,
) -> Result<Asked> {
    let source: Vec<RecapRow> = rows.iter().map(|fetched| recap_row(&fetched.row)).collect();
    let own = &source[stretch.clone()];
    if too_short(own) {
        return Ok(Asked::Told(verbatim(own)));
    }
    let request_of = Cycle1Request { preset: plan.preset.clone(), timeout_ms: plan.timeout };
    let mut notes = Vec::new();
    for ask in asks(&source, stretch) {
        let mut note = None;
        for attempt in 0..2 {
            if rows.iter().any(|fetched| writer.exposes(&fetched.row, &fetched.row.content)) {
                return Ok(Asked::Marked);
            }
            out.calls += 1;
            out.retries += attempt;
            let reply = llm.call(&request_of, cancel, &ask.request).await;
            if cancel.is_cancelled() {
                return Err(MemoryError::Cancelled);
            }
            match reply {
                Ok(reply) => note = told(&ask.rows, &reply),
                Err(error) => return Ok(Asked::Left("llm_error", Some(error))),
            }
            if note.is_some() {
                break;
            }
        }
        let Some(note) = note else { return Ok(Asked::Left("unreadable_reply", None)) };
        notes.push(note);
    }
    Ok(Asked::Told(joined(notes).expect("a stretch makes a request")))
}

/// Has `stretch` of a session's `rows` recapped and stores it; one without a recap stays pending.
pub async fn recap_stretch(
    writer: &RecapWriter,
    llm: &dyn Cycle1Llm,
    plan: &Plan,
    rows: &[Fetched],
    stretch: Range<usize>,
    cancel: &CancellationToken,
) -> Result<StretchResult> {
    if cancel.is_cancelled() {
        return Err(MemoryError::Cancelled);
    }
    let members: Vec<Row> = rows[stretch.clone()].iter().map(|fetched| fetched.row.clone()).collect();
    let ids: Vec<i64> = members.iter().map(|row| row.id).collect();
    let mut out = StretchResult { rows: members.len(), ..StretchResult::default() };
    if members.iter().all(|row| js_trim(&row.content).is_empty()) {
        mark_terminal_rows(&writer.db, &ids, (writer.now)()).await;
        out.prefiltered_row_ids = ids;
        return Ok(out);
    }
    let from = stretch.start.saturating_sub(1);
    let within = stretch.start - from..stretch.end - from;
    let (reason, error) = match asked(writer, llm, plan, &rows[from..stretch.end], &within, cancel, &mut out).await? {
        Asked::Marked => return Ok(out),
        Asked::Left(reason, error) => (reason, error),
        Asked::Told(text) => match writer.commit(&members, &text, cancel).await {
            Ok(true) => {
                out.recaps = 1;
                out.members = ids.len() as i64;
                return Ok(out);
            }
            // Another writer has its rows, or they changed: what is still free is read anew by the next run.
            Ok(false) => {
                log(&format!("[cycle1] stretch from {} not stored: its rows were taken or changed\n", ids[0]));
                return Ok(out);
            }
            Err(error) => ("commit_failed", Some(error.message())),
        },
    };
    log(&format!("[cycle1] stretch from {} left pending, {reason}: {}\n", ids[0], error.as_deref().unwrap_or("no note could be read")));
    let answered = error.is_none();
    mark_left_pending(&writer.db, &ids, answered, (writer.now)()).await;
    out.left = 1;
    out.failed_row_ids = ids;
    out.invalid.push(reason);
    Ok(out)
}
