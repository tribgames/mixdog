//! A projected frame's rows applied in a writer transaction, within a row budget: frames, compactions and rewinds.

use super::*;

pub(super) fn pos_params(pos: &FramePos) -> (i64, i64, i64) {
    (pos.ordinal as i64, i64::from(pos.file_no), pos.offset as i64)
}

pub(super) fn write_prompt(tx: &Transaction<'_>, session: &str, ordinal: i64, text: &str) -> rusqlite::Result<()> {
    let key = crate::title::prompt_history_key(text);
    tx.prepare_cached(
        "INSERT OR REPLACE INTO prompt_occurrences (session, ordinal, key, text, superseded_rev)
         VALUES (?1, ?2, ?3, ?4, NULL)",
    )?
    .execute(params![session, ordinal, key, text])?;
    tx.prepare_cached(
        "INSERT INTO prompt_history (session, key, ordinal, text) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(session, key) DO UPDATE SET ordinal = excluded.ordinal, text = excluded.text",
    )?
    .execute(params![session, key, ordinal, text])?;
    Ok(())
}

pub(super) fn write_aliases(tx: &Transaction<'_>, session: &str, aliases: &[String], ordinal: i64) -> rusqlite::Result<()> {
    for alias in aliases {
        tx.prepare_cached("INSERT OR IGNORE INTO history_alias (session, alias, ordinal) VALUES (?1, ?2, ?3)")?.execute(params![session, alias, ordinal])?;
    }
    Ok(())
}

/// The alias under which a session's `history_alias` rows say how far its aliases are known to be whole: the ordinal every stored body
/// below which had its names written ([`SqliteStore::write_names`]). No client's id: those are printable.
pub(super) const NAMES_WHOLE_BELOW: &str = "\u{1}whole-below";

/// Writes the aliases `names` of `session`'s rows, whole below the ordinal `below` from here. Nothing for a session that is gone.
pub(super) fn write_names_on(tx: &Transaction<'_>, session: &str, below: i64, names: &[(u64, Vec<String>)]) -> rusqlite::Result<()> {
    // A deleted session's rows are still read through a fork of it.
    let held = tx
        .prepare_cached("SELECT 1 FROM sessions WHERE id = ?1 AND (deleted = 0 OR EXISTS (SELECT 1 FROM fork_edges e WHERE e.base = ?1))")?
        .exists([session])?;
    if !held {
        return Ok(());
    }
    for (ordinal, aliases) in names {
        write_aliases(tx, session, aliases, *ordinal as i64)?;
    }
    tx.prepare_cached("DELETE FROM history_alias WHERE session = ?1 AND alias = ?2 AND ordinal < ?3")?.execute(params![session, NAMES_WHOLE_BELOW, below])?;
    write_aliases(tx, session, &[NAMES_WHOLE_BELOW.to_owned()], below)
}

pub(super) fn serde_name<T: serde::Serialize>(v: &T) -> String {
    match serde_json::to_value(v).expect("enum encodes") {
        serde_json::Value::String(s) => s,
        other => unreachable!("enum as {other}"),
    }
}

/// The history row an amend of `iid` changes, found through its id: by the session's order alone the lookup walks the
/// session's history back to it.
pub(crate) const AMEND_TARGET_SQL: &str = "SELECT ordinal FROM history INDEXED BY history_iid
     WHERE session = ?1 AND iid = ?2 AND superseded_rev IS NULL ORDER BY ordinal DESC LIMIT 1";

/// Applies one frame within `budget` rows: `(rows written, frame complete)`. Only a
/// rewind can be incomplete; it resumes where it stopped (its updates are idempotent).
pub(super) fn apply_frame(tx: &Transaction<'_>, session: &str, frame: &ProjectedFrame, budget: usize, cap: usize) -> rusqlite::Result<(usize, bool)> {
    let need = frame.rows();
    if need > budget && need <= cap {
        return Ok((0, false));
    }
    let (ordinal, file_no, offset) = pos_params(&frame.pos);
    let len = frame.frame_len as i64;
    let mut used = need;
    match &frame.kind {
        FrameKind::Session { base } => {
            if let Some(base) = base {
                tx.prepare_cached("INSERT OR IGNORE INTO fork_edges (base, child) VALUES (?1, ?2)")?.execute(params![base.session.as_str(), session])?;
                let end = base.end_ordinal_exclusive as i64;
                crate::message_index::open_view(tx, session, ordinal, base.session.as_str(), end, end)?;
            }
        }
        FrameKind::Item { iid, turn, form, model, visible, prompt, msg, facets, aliases } => {
            if let Some(msg) = msg {
                crate::message_index::add_item(tx, session, ordinal, (file_no, offset, len), iid, msg)?;
            }
            if let Some(text) = prompt {
                write_prompt(tx, session, ordinal, text)?;
            }
            tx.prepare_cached(
                "INSERT OR REPLACE INTO history (session, ordinal, iid, turn, form, model, visible, file_no,
                 frame_offset, frame_len, amend_ordinal, superseded_rev, facets, end_form)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, NULL, ?11,
                 coalesce((SELECT end_form FROM turns WHERE session = ?1 AND rid = ?4), 0))",
            )?
            .execute(params![
                session,
                ordinal,
                iid,
                turn,
                i64::from(*form == Form::Display),
                model,
                visible,
                file_no,
                offset,
                len,
                facets.as_ref().map(|f| serde_json::to_string(f).expect("facets are plain data"))
            ])?;
            write_aliases(tx, session, aliases, ordinal)?;
        }
        FrameKind::Amend { iid, msg, aliases } => {
            if let Some(msg) = msg {
                crate::message_index::amend(tx, session, iid, ordinal, (file_no, offset, len), msg)?;
            }
            let target: Option<i64> = tx.prepare_cached(AMEND_TARGET_SQL)?.query_row(params![session, iid], |r| r.get(0)).optional()?;
            if let Some(target) = target {
                tx.prepare_cached(
                    "INSERT OR REPLACE INTO amends (session, ordinal, target_ordinal, file_no, frame_offset,
                     frame_len, superseded_rev) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
                )?
                .execute(params![session, ordinal, target, file_no, offset, len])?;
                tx.prepare_cached("UPDATE history SET amend_ordinal = ?3 WHERE session = ?1 AND ordinal = ?2")?.execute(params![session, target, ordinal])?;
                write_aliases(tx, session, aliases, target)?;
            }
        }
        FrameKind::Rewind { to_ordinal } => {
            let (rewound, complete) = apply_rewind(tx, session, *to_ordinal as i64, ordinal, budget)?;
            if !complete {
                return Ok((rewound, false));
            }
            used = rewound;
        }
        FrameKind::Compacted { rows, dropped, .. } => {
            write_compaction_row(tx, session, frame)?;
            if let Some(dropped) = dropped {
                let mut put = tx.prepare_cached("INSERT OR IGNORE INTO compaction_dropped (session, kind, id, ordinal) VALUES (?1, ?2, ?3, ?4)")?;
                for id in &dropped.message_ids {
                    put.execute(params![session, 0, id, ordinal])?;
                }
                for id in &dropped.call_ids {
                    put.execute(params![session, 1, id, ordinal])?;
                }
            }
            // The context restarts here: a new epoch whose totals count from the replacement.
            crate::message_index::add_compaction(tx, session, ordinal, (file_no, offset, len), rows)?;
        }
        FrameKind::Run { rid, phase, end } => match phase {
            RunPhase::Started => {
                tx.prepare_cached(
                    "INSERT OR REPLACE INTO turns (session, rid, started_ordinal, end_ordinal, phase, superseded_rev, end_form)
                     VALUES (?1, ?2, ?3, NULL, 'started', NULL, ?4)",
                )?
                .execute(params![session, rid, ordinal, i64::from(*end == Some(TurnEndForm::Display))])?;
                // The turn's input row is written before this frame: it holds the turn's form too.
                if *end == Some(TurnEndForm::Display) {
                    tx.prepare_cached("UPDATE history INDEXED BY history_turn SET end_form = 1 WHERE session = ?1 AND turn = ?2 AND model = 1")?
                        .execute(params![session, rid])?;
                }
            }
            RunPhase::Attempt => {}
            ended => {
                tx.prepare_cached("UPDATE turns SET end_ordinal = ?3, phase = ?4 WHERE session = ?1 AND rid = ?2")?.execute(params![
                    session,
                    rid,
                    ordinal,
                    serde_name(ended)
                ])?;
            }
        },
        FrameKind::Approval { aid, rid, phase } => match phase {
            ApprovalPhase::Requested => {
                tx.prepare_cached(
                    "INSERT OR REPLACE INTO approvals (session, aid, rid, ordinal, file_no, frame_offset, frame_len)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )?
                .execute(params![session, aid, rid, ordinal, file_no, offset, len])?;
            }
            ApprovalPhase::Decided | ApprovalPhase::Expired => {
                tx.prepare_cached("DELETE FROM approvals WHERE session = ?1 AND aid = ?2")?.execute(params![session, aid])?;
            }
        },
        // No rewind mark: the boundary lives while its anchor row does (FORMAT.md §5.3).
        FrameKind::ModelSwitch { anchor, entry } => {
            tx.prepare_cached(
                "INSERT OR REPLACE INTO model_switches (session, ordinal, anchor_ordinal, anchor_iid, provider,
                 model_id, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?
            .execute(params![
                session,
                ordinal,
                anchor.ordinal as i64,
                anchor.iid.as_str(),
                entry.provider.as_str(),
                entry.model_id.as_str(),
                entry.at
            ])?;
        }
        FrameKind::Other => {}
    }
    frame_tail(tx, session, frame)?;
    Ok((used, true))
}

/// What every frame ends with, once its own rows are in: its op, its receipt, and the session's cursor past it.
pub(super) fn frame_tail(tx: &Transaction<'_>, session: &str, frame: &ProjectedFrame) -> rusqlite::Result<()> {
    let (ordinal, file_no, offset) = pos_params(&frame.pos);
    let len = frame.frame_len as i64;
    if let Some(op) = &frame.op {
        tx.prepare_cached(
            "INSERT INTO thread_ops (session, op_id, method, payload_digest, state, ordinal, file_no,
             frame_offset, frame_len) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(session, op_id) DO UPDATE SET state = excluded.state, ordinal = excluded.ordinal,
             file_no = excluded.file_no, frame_offset = excluded.frame_offset, frame_len = excluded.frame_len",
        )?
        .execute(params![session, op.id, op.method, op.digest, serde_name(&op.state), ordinal, file_no, offset, len])?;
    }
    if let Some(receipt) = &frame.receipt {
        tx.prepare_cached("INSERT OR IGNORE INTO submissions (session, submission_id, ordinal, answer) VALUES (?1, ?2, ?3, ?4)")?.execute(params![
            session,
            receipt.submission,
            ordinal,
            receipt.answer.to_string()
        ])?;
    }
    tx.prepare_cached(
        "UPDATE sessions SET projected_file_no = ?2, projected_offset = ?3, projected_ordinal = ?4,
         newest_file_no = max(newest_file_no, ?2), history_rev = ?5, row_count = ?6, visible_count = ?7
         WHERE id = ?1",
    )?
    .execute(params![session, file_no, offset + len, ordinal + 1, frame.history_rev as i64, frame.rows as i64, frame.visible_rows as i64])?;
    Ok(())
}

/// One frame within what is left of `budget`, from the `done` parts of it already in: `(parts in now, frame complete)`.
/// Room is taken before a row is written. A frame that fits a transaction goes in whole, or waits for the next when the
/// room left is short of it; a compaction larger than a transaction goes in a row at a time, and a rewind in its own
/// bounded steps, the cursor moving only with the last part. Only an item with more aliases than a transaction has rows
/// goes in whole past the bound, alone in its transaction.
pub(super) fn apply_frame_part(
    tx: &Transaction<'_>,
    session: &str,
    frame: &ProjectedFrame,
    done: usize,
    budget: &mut Budget,
) -> rusqlite::Result<(usize, bool)> {
    let need = frame.rows() + 2;
    match &frame.kind {
        FrameKind::Rewind { .. } => {
            // Its updates are idempotent and sized to the room they are given, at least one version (four rows).
            let room = if budget.fresh() { budget.rows.max(4) } else { budget.rows };
            if room < 4 {
                return Ok((done, false));
            }
            let (used, complete) = apply_frame(tx, session, frame, room, room)?;
            budget.charge(used + 2 * usize::from(complete));
            Ok((done + used.max(1), complete))
        }
        FrameKind::Compacted { .. } if need > budget.cap => apply_compaction_part(tx, session, frame, done, budget),
        _ => {
            if !budget.reserve(need) {
                if !(budget.fresh() && need > budget.cap) {
                    return Ok((done, false));
                }
                budget.charge(need);
            }
            apply_frame(tx, session, frame, usize::MAX, usize::MAX)?;
            Ok((done, true))
        }
    }
}

/// The `compactions` row of a `compacted` frame: the divider sits at the compaction's own record, so `boundary` is its
/// ordinal.
pub(super) const COMPACTION_ROW_SQL: &str = "INSERT OR REPLACE INTO compactions (session, ordinal, cid, file_no, frame_offset, frame_len,
     boundary, at, drop_mode, silent, superseded_rev)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL)";

pub(super) fn write_compaction_row(tx: &Transaction<'_>, session: &str, frame: &ProjectedFrame) -> rusqlite::Result<()> {
    let FrameKind::Compacted { cid, at, mode, silent, .. } = &frame.kind else { unreachable!("a compaction") };
    let (ordinal, file_no, offset) = pos_params(&frame.pos);
    tx.prepare_cached(COMPACTION_ROW_SQL)?.execute(params![
        session,
        ordinal,
        cid,
        file_no,
        offset,
        frame.frame_len as i64,
        ordinal,
        at,
        *mode as i64,
        i64::from(*silent)
    ])?;
    Ok(())
}

/// A compaction with more rows than one transaction holds, from part `done` on while `budget` has room: its own row, each
/// dropped id, each replacement row, then its epoch with the frame's tail. Every part is written as the whole frame would
/// write it, and a part written twice is the same row.
pub(super) fn apply_compaction_part(
    tx: &Transaction<'_>,
    session: &str,
    frame: &ProjectedFrame,
    done: usize,
    budget: &mut Budget,
) -> rusqlite::Result<(usize, bool)> {
    let FrameKind::Compacted { rows, dropped, .. } = &frame.kind else { unreachable!("a compaction") };
    let (ordinal, file_no, offset) = pos_params(&frame.pos);
    let len = frame.frame_len as i64;
    let ids: Vec<(i64, &String)> =
        dropped.iter().flat_map(|dropped| dropped.message_ids.iter().map(|id| (0, id)).chain(dropped.call_ids.iter().map(|id| (1, id)))).collect();
    let total = 2 + ids.len() + rows.len();
    let mut part = done;
    while part < total {
        if !budget.reserve(1) {
            return Ok((part, false));
        }
        if part == 0 {
            write_compaction_row(tx, session, frame)?;
        } else if part <= ids.len() {
            let (kind, id) = ids[part - 1];
            tx.prepare_cached("INSERT OR IGNORE INTO compaction_dropped (session, kind, id, ordinal) VALUES (?1, ?2, ?3, ?4)")?
                .execute(params![session, kind, id, ordinal])?;
        } else if part <= ids.len() + rows.len() {
            crate::message_index::add_compaction_row(tx, session, ordinal, (file_no, offset, len), rows, part - 1 - ids.len())?;
        } else {
            crate::message_index::add_compaction_epoch(tx, session, ordinal, rows)?;
            frame_tail(tx, session, frame)?;
        }
        part += 1;
    }
    Ok((total, true))
}

/// `frames` from `*next` on while `budget` has room: one transaction's worth, with where it goes on (`next`, and `part` of
/// that frame). `true` once every frame is in.
pub(super) fn apply_frames(
    tx: &Transaction<'_>,
    session: &str,
    frames: &[ProjectedFrame],
    next: &mut usize,
    part: &mut usize,
    budget: &mut Budget,
) -> rusqlite::Result<bool> {
    while *next < frames.len() {
        let (done, complete) = apply_frame_part(tx, session, &frames[*next], *part, budget)?;
        if !complete {
            *part = done;
            return Ok(false);
        }
        *part = 0;
        *next += 1;
    }
    Ok(true)
}

/// Supersedes what the rewind frame at `ordinal` takes back down to `to`, within `budget` rows of writes (raised to a
/// small floor so every call makes progress); the flag is whether it all fit.
pub(super) fn apply_rewind(tx: &Transaction<'_>, session: &str, to: i64, ordinal: i64, budget: usize) -> rusqlite::Result<(usize, bool)> {
    // The smallest unit of progress is one version (three writes): a budget below
    // that is raised, so a tiny budget still advances.
    let mut left = budget.saturating_sub(1).max(3);
    let mut used = 1;
    // Prompts first: each superseded occurrence moves its key to the newest live
    // one (two rows per occurrence).
    let keys: Vec<String> = tx
        .prepare_cached(
            "UPDATE prompt_occurrences SET superseded_rev = ?3 WHERE session = ?1 AND ordinal IN
             (SELECT ordinal FROM prompt_occurrences WHERE session = ?1 AND ordinal >= ?2 AND ordinal < ?3
              AND superseded_rev IS NULL LIMIT ?4) RETURNING key",
        )?
        .query_map(params![session, to, ordinal, (left / 2) as i64], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for key in &keys {
        refresh_prompt(tx, session, key)?;
    }
    left -= 2 * keys.len();
    used += 2 * keys.len();
    if left < 2 {
        return Ok((used, false));
    }
    for table in ["history", "amends", "compactions"] {
        let sql = format!(
            "UPDATE {table} SET superseded_rev = ?3 WHERE session = ?1 AND ordinal IN
             (SELECT ordinal FROM {table} WHERE session = ?1 AND ordinal >= ?2 AND ordinal < ?3
              AND superseded_rev IS NULL LIMIT ?4)"
        );
        let n = tx.prepare_cached(&sql)?.execute(params![session, to, ordinal, left as i64])?;
        left -= n;
        used += n;
        if left == 0 {
            return Ok((used, false));
        }
    }
    let (n, complete) = crate::message_index::rewind(tx, session, to, ordinal, left)?;
    debug_assert!(n <= left, "rewind wrote {n} rows with {left} left");
    left = left.saturating_sub(n);
    used += n;
    if !complete || left == 0 {
        return Ok((used, false));
    }
    let n = tx
        .prepare_cached(
            "UPDATE turns SET superseded_rev = ?3 WHERE session = ?1 AND rid IN
             (SELECT rid FROM turns WHERE session = ?1 AND started_ordinal >= ?2
              AND started_ordinal < ?3 AND superseded_rev IS NULL LIMIT ?4)",
        )?
        .execute(params![session, to, ordinal, left as i64])?;
    left -= n;
    used += n;
    // Surviving items whose live amend was superseded fall back to the newest live one.
    let n = tx
        .prepare_cached(
            "UPDATE history SET amend_ordinal = (SELECT max(a.ordinal) FROM amends a
               WHERE a.session = history.session AND a.target_ordinal = history.ordinal
               AND a.superseded_rev IS NULL)
             WHERE session = ?1 AND ordinal IN (SELECT ordinal FROM history WHERE session = ?1
               AND ordinal < ?2 AND amend_ordinal >= ?2 AND superseded_rev IS NULL LIMIT ?3)",
        )?
        .execute(params![session, to, left as i64])?;
    left -= n;
    used += n;
    let n = tx
        .prepare_cached(
            "DELETE FROM approvals WHERE session = ?1 AND aid IN (SELECT aid FROM approvals
             WHERE session = ?1 AND ordinal >= ?2 LIMIT ?3)",
        )?
        .execute(params![session, to, left as i64])?;
    left -= n;
    used += n;
    Ok((used, left != 0))
}

/// Points `key`'s prompt-history row at its newest live occurrence, or removes it.
pub(super) fn refresh_prompt(tx: &Transaction<'_>, session: &str, key: &str) -> rusqlite::Result<()> {
    let newest: Option<(i64, String)> = tx.prepare_cached(PROMPT_NEWEST_SQL)?.query_row([session, key], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    match newest {
        Some((ordinal, text)) => tx
            .prepare_cached("UPDATE prompt_history SET ordinal = ?3, text = ?4 WHERE session = ?1 AND key = ?2")?
            .execute(params![session, key, ordinal, text])?,
        None => tx.prepare_cached("DELETE FROM prompt_history WHERE session = ?1 AND key = ?2")?.execute([session, key])?,
    };
    Ok(())
}
