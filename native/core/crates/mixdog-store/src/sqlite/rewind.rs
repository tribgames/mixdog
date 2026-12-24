//! The prompts a thread can be rewound to and what a rewind to one removes, answered from the index: every live prompt
//! of the lineage whatever a window of it holds, a compaction's archived ones included (an occurrence is a target for
//! as long as no rewind superseded it).

use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use rusqlite::Connection;
use rusqlite::OptionalExtension;
use rusqlite::params;

use super::DbError;
use super::HistoryRow;
use super::LineageLevel;
use super::SqliteStore;
use super::amend_bound;
use super::clamp_i64;
use super::counted;
use super::history_rev_on;
use super::history_row;
use super::level_bounds;
use super::levels;
use super::row_frame;
use crate::compaction_view::DropMode;

/// A prompt a rewind can name: its record's place in the lineage and the text the rewind hands back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindTarget {
    /// The lineage level whose log holds the record (0: the thread's own).
    pub level: usize,
    pub ordinal: u64,
    pub iid: String,
    pub text: String,
}

/// What a rewind to a target removes from the lineage: every live record from the target's on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RewindCut {
    /// The records that show rows.
    pub removed: u64,
    /// The records of the model's history.
    pub messages: u64,
}

/// One live history row in an undo suffix, including hidden (`visible = false`) rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoHistoryRow {
    /// The lineage level whose log holds the record (0: the thread's own).
    pub level: usize,
    /// Whether the row is visible in normal transcript reads (`history.visible = 1`).
    pub visible: bool,
    pub row: HistoryRow,
}

/// The resolved live target row for an undo read, before session-level eligibility checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoTargetRow {
    pub row: UndoHistoryRow,
    /// Live prompt occurrence text from `prompt_occurrences`, when this row has one.
    pub prompt_text: Option<String>,
    /// True when an earlier live model message row already exists for this row's turn.
    pub has_earlier_turn_message: bool,
}

/// Consistent index snapshot for an undo read: target row, full live suffix (visible and hidden)
/// from the target ordinal to the end of history across the lineage, cut counts, history revision,
/// and observed tail ordinal (`sessions.projected_ordinal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoIndexSnapshot {
    pub history_rev: u64,
    pub observed_tail_ordinal: u64,
    pub target: UndoTargetRow,
    pub cut: RewindCut,
    /// Every live history row from `target.row.row.ordinal` through the end of the lineage,
    /// oldest first, including hidden (`visible = false`) rows.
    pub suffix: Vec<UndoHistoryRow>,
}

/// Which of a thread's own live model messages [`SqliteStore::own_messages_on_lane`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageSpan {
    /// The newest `limit` recorded below the ordinal `before`, newest first.
    Below { before: u64, limit: usize },
    /// Every one recorded, or amended, at or above this ordinal.
    Since(u64),
}

/// The rows of a [`MessageSpan`], and the state of the index just before they were read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnMessages {
    pub history_rev: u64,
    /// The index held every record below this ordinal.
    pub tail_ordinal: u64,
    pub rows: Vec<HistoryRow>,
}

const TARGET: &str = "SELECT p.ordinal, h.iid, p.text";
const LIVE: &str = "h.ordinal < ?2 AND h.visible = 1 AND (h.superseded_rev IS NULL OR h.superseded_rev >= ?3)";
const UNDO_ROW_COLS: &str = "h.ordinal, h.iid, h.turn, h.form, h.model, h.file_no, h.frame_offset, h.frame_len,
       am.ordinal, am.file_no, am.frame_offset, am.frame_len,
       h.facets, h.end_form, h.visible";
const UNDO_AMEND_JOIN: &str = "LEFT JOIN amends am ON am.session = h.session AND am.ordinal = (
       SELECT max(x.ordinal) FROM amends x
       WHERE x.session = h.session AND x.target_ordinal = h.ordinal
         AND x.ordinal < ?5 AND (x.superseded_rev IS NULL OR x.superseded_rev >= ?5)
     )";

fn target(level: usize) -> impl Fn(&rusqlite::Row<'_>) -> rusqlite::Result<RewindTarget> {
    move |row| Ok(RewindTarget { level, ordinal: row.get::<_, i64>(0)? as u64, iid: row.get(1)?, text: row.get(2)? })
}

/// The lookups a client's id makes, in turn: `by_alias` for `alias` (when it names one), then `by_iid` for each of `ids`.
fn lookups<'a>(by_alias: &'a str, alias: &'a str, by_iid: &'a str, ids: &'a [String]) -> Vec<(&'a str, &'a str)> {
    Some((by_alias, alias)).filter(|(_, alias)| !alias.is_empty()).into_iter().chain(ids.iter().map(|id| (by_iid, id.as_str()))).collect()
}

fn history_state_on(c: &Connection, lineage: &[LineageLevel]) -> rusqlite::Result<(u64, u64)> {
    let (rev, projected): (i64, i64) = c
        .prepare_cached("SELECT history_rev, projected_ordinal FROM sessions WHERE id = ?1")?
        .query_row([&lineage[0].session], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .unwrap_or((0, 0));
    Ok((rev as u64, projected as u64))
}

fn undo_target_on(
    c: &Connection,
    lineage: &[LineageLevel],
    cut: Option<u64>,
    ids: &[String],
    alias: &str,
    compactions: &mut crate::archive_index::Compactions<'_>,
) -> Result<Option<(UndoHistoryRow, Option<String>)>, DbError> {
    // Matches live rows regardless of `h.visible` and regardless of `prompt_occurrences` so the
    // session layer can classify hidden wakes, mid-turn steers, room rows, and synthetic prompts.
    let by_alias = format!(
        "SELECT {UNDO_ROW_COLS}, p.text
         FROM history_alias a
         CROSS JOIN history h ON h.session = a.session AND h.ordinal = a.ordinal
         {UNDO_AMEND_JOIN}
         LEFT JOIN prompt_occurrences p ON p.session = h.session AND p.ordinal = h.ordinal
           AND (p.superseded_rev IS NULL OR p.superseded_rev >= ?3)
         WHERE a.session = ?1 AND a.alias = ?4 AND h.ordinal < ?2
           AND (h.superseded_rev IS NULL OR h.superseded_rev >= ?3)
         ORDER BY h.ordinal ASC LIMIT 1"
    );
    let by_iid = format!(
        "SELECT {UNDO_ROW_COLS}, p.text
         FROM history h INDEXED BY history_iid
         {UNDO_AMEND_JOIN}
         LEFT JOIN prompt_occurrences p ON p.session = h.session AND p.ordinal = h.ordinal
           AND (p.superseded_rev IS NULL OR p.superseded_rev >= ?3)
         WHERE h.session = ?1 AND h.iid = ?4 AND h.ordinal < ?2
           AND (h.superseded_rev IS NULL OR h.superseded_rev >= ?3)
         ORDER BY h.ordinal ASC LIMIT 1"
    );
    for (sql, name) in lookups(&by_alias, alias, &by_iid, ids) {
        for level in (0..lineage.len()).rev() {
            let (below, floor) = level_bounds(lineage, cut, level, u64::MAX);
            let amend_cap = amend_bound(lineage, cut, level);
            let mut stmt = c.prepare_cached(sql)?;
            let mut rows = stmt.query(params![lineage[level].session, clamp_i64(below), floor, name, amend_cap])?;
            if let Some(r) = rows.next()? {
                let (frame, _) = row_frame(r)?;
                let visible = r.get::<_, i64>(14)? != 0;
                let prompt_text: Option<String> = r.get(15)?;
                let row = history_row(c, lineage, level, floor, amend_cap, compactions, r, frame)?;
                return Ok(Some((UndoHistoryRow { level, visible, row }, prompt_text)));
            }
        }
    }
    Ok(None)
}

fn has_earlier_turn_message_on(c: &Connection, lineage: &[LineageLevel], cut: Option<u64>, target: &UndoHistoryRow) -> Result<bool, DbError> {
    let Some(turn) = target.row.turn.as_deref().filter(|t| !t.is_empty()) else {
        return Ok(false);
    };
    const EARLIER_SQL: &str = "SELECT 1 FROM history h INDEXED BY history_turn
         WHERE h.session = ?1 AND h.turn = ?2 AND h.ordinal < ?3 AND h.model = 1 AND h.form = 0
           AND (h.superseded_rev IS NULL OR h.superseded_rev >= ?4)
         LIMIT 1";
    for level in (target.level..lineage.len()).rev() {
        let (level_below, floor) = level_bounds(lineage, cut, level, u64::MAX);
        let below = if level == target.level { level_below.min(target.row.ordinal) } else { level_below };
        let exists =
            c.prepare_cached(EARLIER_SQL)?.query_row(params![lineage[level].session, turn, clamp_i64(below), floor], |_| Ok(true)).optional()?.unwrap_or(false);
        if exists {
            return Ok(true);
        }
    }
    Ok(false)
}

fn undo_suffix_on(
    c: &Connection,
    lineage: &[LineageLevel],
    cut: Option<u64>,
    start_level: usize,
    start_ordinal: u64,
    compactions: &mut crate::archive_index::Compactions<'_>,
) -> Result<Vec<UndoHistoryRow>, DbError> {
    // Deliberately omits `h.visible = 1` so hidden wake turns and other hidden rows are included.
    let sql = format!(
        "SELECT {UNDO_ROW_COLS}
         FROM history h
         {UNDO_AMEND_JOIN}
         WHERE h.session = ?1 AND h.ordinal >= ?2 AND h.ordinal < ?3
           AND (h.superseded_rev IS NULL OR h.superseded_rev >= ?4)
         ORDER BY h.ordinal ASC"
    );
    let mut out = Vec::new();
    for level in (0..=start_level).rev() {
        let from = if level == start_level { start_ordinal } else { 0 };
        let (below, floor) = level_bounds(lineage, cut, level, u64::MAX);
        if below <= from {
            continue;
        }
        let amend_cap = amend_bound(lineage, cut, level);
        let mut stmt = c.prepare_cached(&sql)?;
        let mut rows = stmt.query(params![lineage[level].session, clamp_i64(from), clamp_i64(below), floor, amend_cap])?;
        while let Some(r) = rows.next()? {
            let (frame, _) = row_frame(r)?;
            let visible = r.get::<_, i64>(14)? != 0;
            let row = history_row(c, lineage, level, floor, amend_cap, compactions, r, frame)?;
            out.push(UndoHistoryRow { level, visible, row });
        }
    }
    Ok(out)
}

fn own_messages_on(c: &Connection, own: &[LineageLevel], span: MessageSpan) -> Result<OwnMessages, DbError> {
    // Omits `h.visible = 1` as the undo suffix does: a wake whose completion card stands is a hidden prompt.
    const OWN: &str = "(h.superseded_rev IS NULL OR h.superseded_rev >= ?4) AND h.model = 1 AND h.form = 0";
    let (history_rev, tail_ordinal) = history_state_on(c, own)?;
    let (floor, amend_cap) = (level_bounds(own, None, 0, u64::MAX).1, amend_bound(own, None, 0));
    let mut compactions = crate::archive_index::Compactions::new(c, own, None);
    let mut out = Vec::new();
    let mut read = |sql: &str, ordinal: u64, limit: usize| -> Result<(), DbError> {
        let mut stmt = c.prepare_cached(sql)?;
        let mut rows = stmt.query(params![own[0].session, clamp_i64(ordinal), clamp_i64(limit as u64), floor, amend_cap])?;
        while let Some(r) = rows.next()? {
            let (frame, _) = row_frame(r)?;
            out.push(history_row(c, own, 0, floor, amend_cap, &mut compactions, r, frame)?);
        }
        Ok(())
    };
    match span {
        MessageSpan::Below { before, limit } => read(
            &format!(
                "SELECT {UNDO_ROW_COLS} FROM history h {UNDO_AMEND_JOIN}
                 WHERE h.session = ?1 AND h.ordinal < ?2 AND {OWN} ORDER BY h.ordinal DESC LIMIT ?3"
            ),
            before,
            limit,
        )?,
        MessageSpan::Since(from) => {
            read(
                &format!(
                    "SELECT {UNDO_ROW_COLS} FROM (SELECT DISTINCT target_ordinal FROM amends WHERE session = ?1 AND ordinal >= ?2) changed
                     CROSS JOIN history h ON h.session = ?1 AND h.ordinal = changed.target_ordinal {UNDO_AMEND_JOIN}
                     WHERE h.ordinal < ?2 AND {OWN} LIMIT ?3"
                ),
                from,
                usize::MAX,
            )?;
            read(
                &format!(
                    "SELECT {UNDO_ROW_COLS} FROM history h {UNDO_AMEND_JOIN}
                     WHERE h.session = ?1 AND h.ordinal >= ?2 AND {OWN} ORDER BY h.ordinal ASC LIMIT ?3"
                ),
                from,
                usize::MAX,
            )?;
        }
    }
    Ok(OwnMessages { history_rev, tail_ordinal, rows: out })
}

/// The live prompts of the lineage older than `before`, newest first, at most `limit`.
fn targets_on(c: &Connection, lineage: &[LineageLevel], cut: Option<u64>, before: Option<u64>, limit: usize) -> Result<Vec<RewindTarget>, DbError> {
    let sql = format!(
        "{TARGET} FROM prompt_occurrences p CROSS JOIN history h ON h.session = p.session AND h.ordinal = p.ordinal
         WHERE p.session = ?1 AND p.ordinal < ?2 AND (p.superseded_rev IS NULL OR p.superseded_rev >= ?3) AND h.visible = 1
         ORDER BY p.ordinal DESC LIMIT ?4"
    );
    let mut found = Vec::new();
    // A level's ordinals are above its base's: the thread's own prompts are the newest.
    for level in 0..lineage.len() {
        if found.len() >= limit {
            break;
        }
        let (below, floor) = level_bounds(lineage, cut, level, before.unwrap_or(u64::MAX));
        let mut rows = c.prepare_cached(&sql)?;
        let rows = rows.query_map(params![lineage[level].session, clamp_i64(below), floor, (limit - found.len()) as i64], target(level))?;
        for row in rows {
            found.push(row?);
        }
    }
    Ok(found)
}

/// The prompt a client's id names: the oldest live one `alias` names (a row shows its submission id before another
/// row's item id), else the oldest whose record is one of `ids`.
fn target_on(c: &Connection, lineage: &[LineageLevel], cut: Option<u64>, ids: &[String], alias: &str) -> Result<Option<RewindTarget>, DbError> {
    let by_alias = format!(
        "{TARGET} FROM history_alias a CROSS JOIN history h ON h.session = a.session AND h.ordinal = a.ordinal
         CROSS JOIN prompt_occurrences p ON p.session = h.session AND p.ordinal = h.ordinal
         WHERE a.session = ?1 AND a.alias = ?4 AND {LIVE} ORDER BY h.ordinal LIMIT 1"
    );
    let by_iid = format!(
        "{TARGET} FROM history h INDEXED BY history_iid
         CROSS JOIN prompt_occurrences p ON p.session = h.session AND p.ordinal = h.ordinal
         WHERE h.session = ?1 AND h.iid = ?4 AND {LIVE} ORDER BY h.ordinal LIMIT 1"
    );
    for (sql, name) in lookups(&by_alias, alias, &by_iid, ids) {
        // The deepest level is the oldest.
        for level in (0..lineage.len()).rev() {
            let (below, floor) = level_bounds(lineage, cut, level, u64::MAX);
            let found = c.prepare_cached(sql)?.query_row(params![lineage[level].session, clamp_i64(below), floor, name], target(level)).optional()?;
            if found.is_some() {
                return Ok(found);
            }
        }
    }
    Ok(None)
}

/// The live records of the lineage from `ordinal` on.
fn cut_on(c: &Connection, lineage: &[LineageLevel], cut: Option<u64>, ordinal: u64) -> Result<RewindCut, DbError> {
    let mut total = RewindCut { removed: 0, messages: 0 };
    for level in 0..lineage.len() {
        let (below, floor) = level_bounds(lineage, cut, level, u64::MAX);
        if below <= ordinal {
            continue;
        }
        let (removed, messages) = c
            .prepare_cached(
                "SELECT coalesce(sum(visible), 0), coalesce(sum(model), 0) FROM history
                 WHERE session = ?1 AND ordinal >= ?2 AND ordinal < ?3 AND (superseded_rev IS NULL OR superseded_rev >= ?4)",
            )?
            .query_row(params![lineage[level].session, clamp_i64(ordinal), clamp_i64(below), floor], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })?;
        total.removed += removed as u64;
        total.messages += messages as u64;
    }
    Ok(total)
}

impl SqliteStore {
    /// The lineage's live prompts older than `before` (an ordinal; `None`: from the newest), newest first, with the
    /// history revision they were read at. Inside a job already on the read lane.
    pub fn rewind_targets_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        before: Option<u64>,
        limit: usize,
    ) -> Result<(u64, Vec<RewindTarget>), DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| Ok((history_rev_on(c, lineage)?, targets_on(c, lineage, cut, before, limit)?))))
    }

    /// The prompt `alias` or one of `ids` names, with what a rewind to it removes and the history revision both were
    /// read at; `None` when no live prompt is named.
    pub fn rewind_target_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        ids: &[String],
        alias: &str,
    ) -> Result<Option<(u64, RewindTarget, RewindCut)>, DbError> {
        self.with_of(&levels(lineage), |c| {
            counted(c, lineage, |c| {
                let Some(target) = target_on(c, lineage, cut, ids, alias)? else { return Ok(None) };
                let removed = cut_on(c, lineage, cut, target.ordinal)?;
                Ok(Some((history_rev_on(c, lineage)?, target, removed)))
            })
        })
    }

    /// The live model messages of `span` in the log of `session` alone, without what it inherits from a base: hidden ones
    /// and those a compaction took out of the model context included.
    pub fn own_messages_on_lane(&self, _lane: &InLane<InteractiveIo>, session: &str, span: MessageSpan) -> Result<OwnMessages, DbError> {
        let own = [LineageLevel { session: session.to_owned(), end: None }];
        self.with_of(&levels(&own), |c| counted(c, &own, |c| own_messages_on(c, &own, span)))
    }

    /// The level and ordinal of the first live compaction after a turn of the lineage: `last` is the turn's last row, and
    /// `turn` its id, whose run may have ended (and compacted) after that row. A silent restart of the context that takes
    /// nothing out is none: a fork and an import start with one, the context they hold ever since.
    pub fn compaction_after_turn_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        last: (usize, u64),
        turn: Option<&str>,
    ) -> Result<Option<(usize, u64)>, DbError> {
        self.with_of(&levels(lineage), |c| {
            counted(c, lineage, |c| {
                let mut stmt = c.prepare_cached(
                    "SELECT ordinal FROM compactions
                     WHERE session = ?1 AND ordinal < ?4 AND (superseded_rev IS NULL OR superseded_rev >= ?5)
                       AND ordinal > max(?2, coalesce((SELECT end_ordinal FROM turns WHERE session = ?1 AND rid = ?3), ?2))
                       AND NOT (silent = 1 AND drop_mode = ?6)
                     ORDER BY ordinal LIMIT 1",
                )?;
                for level in (0..=last.0).rev() {
                    let after = if level == last.0 { clamp_i64(last.1) } else { -1 };
                    let (below, floor) = level_bounds(lineage, cut, level, u64::MAX);
                    let found = stmt
                        .query_row(params![lineage[level].session, after, turn, clamp_i64(below), floor, DropMode::Nothing as i64], |r| r.get::<_, i64>(0))
                        .optional()?;
                    if let Some(ordinal) = found {
                        return Ok(Some((level, ordinal as u64)));
                    }
                }
                Ok(None)
            })
        })
    }

    /// Resolve `alias` or one of `ids` across `lineage` against all live history rows (visible and
    /// hidden), and return the complete live suffix from that row to the end of history (visible
    /// and hidden) together with cut counts, `history_rev`, and observed tail ordinal.
    pub fn undo_snapshot_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        ids: &[String],
        alias: &str,
    ) -> Result<Option<UndoIndexSnapshot>, DbError> {
        self.with_of(&levels(lineage), |c| {
            counted(c, lineage, |c| {
                let mut compactions = crate::archive_index::Compactions::new(c, lineage, cut);
                let Some((row, prompt_text)) = undo_target_on(c, lineage, cut, ids, alias, &mut compactions)? else {
                    return Ok(None);
                };
                let (history_rev, observed_tail_ordinal) = history_state_on(c, lineage)?;
                let has_earlier_turn_message = has_earlier_turn_message_on(c, lineage, cut, &row)?;
                let cut_counts = cut_on(c, lineage, cut, row.row.ordinal)?;
                let suffix = undo_suffix_on(c, lineage, cut, row.level, row.row.ordinal, &mut compactions)?;
                Ok(Some(UndoIndexSnapshot {
                    history_rev,
                    observed_tail_ordinal,
                    target: UndoTargetRow { row, prompt_text, has_earlier_turn_message },
                    cut: cut_counts,
                    suffix,
                }))
            })
        })
    }
}
