//! Which history rows a page shows as taken out of the model context (1.4.5 `archived`).
//!
//! One mechanism: the compactions that apply to a row are those of the reader's lineage
//! that came after it (the thread's own and its bases', and every compaction of a fork
//! applies to the rows the fork inherits), and each decides by its event
//! (`compaction_view`): `drop_mode` 0 takes every row before it that its replacement did
//! not keep, 1 none, 2 by the ids of `compaction_dropped`, run through `ArchivedRows` over
//! the row's facets. A row is archived when every part it stands for was taken out by some
//! compaction.
#![allow(clippy::disallowed_types, reason = "mixdog-store::archive_index reads the sqlite projection")]

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params};

use crate::compaction_view::{ArchiveRow, ArchivedRows, DropMode, Dropped, IdSets, Identities};
use crate::message_facets::Facets;
use crate::sqlite::LineageLevel;

struct RefIds<'a>(&'a IdSets);

impl Identities for RefIds<'_> {
    fn has_message(&self, id: &str) -> bool {
        self.0.messages.contains(id)
    }

    fn has_call(&self, id: &str) -> bool {
        self.0.calls.contains(id)
    }
}

#[derive(Clone, Copy)]
struct Compaction {
    session_level: usize,
    ordinal: u64,
    mode: DropMode,
}

/// What the compactions took out of one row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verdict {
    /// Every part of the row left the context.
    pub archived: bool,
    /// Its text row left (it has one).
    pub text: bool,
    /// The calls of the row that left.
    pub calls: Vec<String>,
}

/// Whether `iid` is an entry of the replacement of the compaction at `ordinal` of `session`: a row it kept.
const KEPT_ENTRY_SQL: &str = "SELECT EXISTS (SELECT 1 FROM message_rows WHERE session = ?1 AND ordinal = ?2 AND ver = ordinal AND iid = ?3)";

/// Batched counterpart to [`KEPT_ENTRY_SQL`] for one session across a page's `iids`: every replacement entry of theirs
/// from the compaction at `?3` on. It walks the copies those rows have, not each compaction for each row.
pub(crate) const BATCH_KEPT_ENTRY_SQL: &str = "SELECT m.ordinal, m.iid
     FROM message_rows m INDEXED BY message_rows_iid
     WHERE m.session = ?1
       AND m.iid IN (SELECT value FROM json_each(?2))
       AND m.ordinal >= ?3
       AND m.ver = m.ordinal";

/// Batched `compaction_dropped` lookup for one session and kind (`0` message id, `1` call id).
pub(crate) const BATCH_DROPPED_SQL: &str = "SELECT id, ordinal FROM compaction_dropped
     WHERE session = ?1 AND kind = ?2 AND id IN (SELECT value FROM json_each(?3))";

/// The ordinal bound of rows of lineage level `i` for a reader with `cut`.
pub(crate) fn level_bound(lineage: &[LineageLevel], cut: Option<u64>, i: usize) -> i64 {
    let clamp = |v: u64| v.min(i64::MAX as u64) as i64;
    if i > 0 { lineage[i].end.into_iter().chain(cut).min().map_or(i64::MAX, clamp) } else { i64::MAX }
}

/// Where the divider of the compaction at `ordinal` of lineage level `home` sits: at the
/// compaction's own record, `(level, ordinal)`.
pub(crate) fn divider_place(home: usize, ordinal: u64) -> (usize, u64) {
    (home, ordinal)
}

/// The live compactions of a lineage that take anything out, loaded per level as far back as a row asked about needs:
/// those after the row. The newest rows of a thread ask for the few compactions after them, not for every one it wrote.
pub(crate) struct Compactions<'a> {
    c: &'a Connection,
    lineage: &'a [LineageLevel],
    cut: Option<u64>,
    /// Per level: the ordinal its compactions are loaded above, and those, oldest first.
    levels: Vec<Option<(i64, Vec<Compaction>)>>,
}

impl<'a> Compactions<'a> {
    pub fn new(c: &'a Connection, lineage: &'a [LineageLevel], cut: Option<u64>) -> Compactions<'a> {
        Compactions { c, lineage, cut, levels: (0..lineage.len()).map(|_| None).collect() }
    }

    /// The compactions of level `j` after ordinal `above` (`-1`: all) a reader sees: below its range end and the cut, live
    /// as of the fork point (the same bounds as its rows). Those that take nothing out (`drop_mode` 1) decide no row.
    fn level(&mut self, j: usize, above: i64) -> rusqlite::Result<&[Compaction]> {
        let loaded = self.levels[j].as_ref().map(|(from, _)| *from);
        if loaded.is_none_or(|from| above < from) {
            let clamp = |v: u64| v.min(i64::MAX as u64) as i64;
            let level = &self.lineage[j];
            let asof = level.end.map_or(i64::MAX, clamp);
            let bound = if j > 0 { level.end.into_iter().chain(self.cut).min().map_or(i64::MAX, clamp) } else { i64::MAX };
            // Up to where the level is loaded already: the rows of a page are asked about in turn, each a little further back.
            let upto = loaded.map_or(bound, |from| bound.min(from.saturating_add(1)));
            let mut stmt = self.c.prepare_cached(
                "SELECT ordinal, drop_mode FROM compactions WHERE session = ?1 AND ordinal > ?3 AND ordinal < ?4 AND drop_mode <> 1
                 AND (superseded_rev IS NULL OR superseded_rev >= ?2) ORDER BY ordinal",
            )?;
            let rows = stmt.query_map(params![level.session, asof, above, upto], |r| {
                Ok(Compaction { session_level: j, ordinal: r.get::<_, i64>(0)? as u64, mode: DropMode::from_db(r.get(1)?).unwrap_or(DropMode::All) })
            })?;
            let mut found: Vec<Compaction> = rows.collect::<Result<_, _>>()?;
            if let Some((_, newer)) = self.levels[j].take() {
                found.extend(newer);
            }
            self.levels[j] = Some((above, found));
        }
        Ok(self.levels[j].as_ref().map(|(_, loaded)| loaded.as_slice()).unwrap_or_default())
    }

    /// The compactions that apply to a row at `ordinal` of `level`, split by how they decide: `(drop_mode All, drop_mode Ids)`.
    fn later_than(&mut self, level: usize, ordinal: u64) -> rusqlite::Result<(Vec<Compaction>, Vec<Compaction>)> {
        let (mut all, mut ids) = (Vec::new(), Vec::new());
        for j in 0..=level {
            // Every compaction of a level the row's own log was forked into applies; of its own log, those after it.
            let above = if j == level { ordinal.min(i64::MAX as u64) as i64 } else { -1 };
            for comp in self.level(j, above)? {
                if j == level && comp.ordinal <= ordinal {
                    continue;
                }
                match comp.mode {
                    DropMode::Nothing => {}
                    DropMode::All => all.push(*comp),
                    DropMode::Ids => ids.push(*comp),
                }
            }
        }
        Ok((all, ids))
    }

    /// Per `(lineage level, compaction ordinal)` of `ids`: the message and call ids of the row `iid` that compaction dropped.
    fn dropped_by_ids(&self, ids: &[Compaction], iid: &str, facets: &Facets, has_text: bool) -> rusqlite::Result<HashMap<(usize, u64), IdSets>> {
        let iid = facets.id_of(iid);
        let call_ids: Vec<&str> = facets.calls.iter().map(String::as_str).collect();
        let call_json = serde_json::to_string(&call_ids).expect("strings serialize");
        let mut hits: HashMap<(usize, u64), IdSets> = HashMap::new();
        let sessions: HashSet<usize> = ids.iter().map(|c| c.session_level).collect();
        for j in sessions {
            let session = &self.lineage[j].session;
            if has_text {
                let mut stmt = self.c.prepare_cached("SELECT ordinal FROM compaction_dropped WHERE session = ?1 AND kind = 0 AND id = ?2")?;
                for o in stmt.query_map(params![session, iid], |r| r.get::<_, i64>(0))? {
                    hits.entry((j, o? as u64)).or_default().messages.insert(iid.to_owned());
                }
            }
            if !call_ids.is_empty() {
                let mut stmt = self.c.prepare_cached(
                    "SELECT id, ordinal FROM compaction_dropped WHERE session = ?1 AND kind = 1
                     AND id IN (SELECT value FROM json_each(?2))",
                )?;
                for hit in stmt.query_map(params![session, call_json], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
                    let (id, o) = hit?;
                    hits.entry((j, o as u64)).or_default().calls.insert(id);
                }
            }
        }
        Ok(hits)
    }

    /// Pre-loads all live compactions applying to rows at or above `min_ordinal` of `level`, so subsequent
    /// per-row lookups on the page hit memory instead of stepping `compactions` back one row at a time.
    pub fn prefetch(&mut self, level: usize, min_ordinal: u64) -> rusqlite::Result<()> {
        let above = min_ordinal.min(i64::MAX as u64) as i64;
        for j in 0..=level {
            let floor = if j == level { above } else { -1 };
            let _ = self.level(j, floor)?;
        }
        Ok(())
    }

    /// The verdict for the model message row `iid` at `ordinal` of lineage level `level`.
    pub fn verdict(&mut self, level: usize, ordinal: u64, iid: &str, facets: &Facets) -> rusqlite::Result<Verdict> {
        let parts = facets.rows(iid);
        let mut text = false;
        let mut calls = vec![false; parts.calls.len()];
        let mut everything = false;
        let (all, ids) = self.later_than(level, ordinal)?;
        for comp in all {
            let clamp = |v: u64| v.min(i64::MAX as u64) as i64;
            let kept: bool =
                self.c.prepare_cached(KEPT_ENTRY_SQL)?.query_row(params![self.lineage[comp.session_level].session, clamp(comp.ordinal), iid], |r| r.get(0))?;
            // The first compaction that did not keep the row took all of it out: no later one is asked.
            if !kept {
                everything = true;
                break;
            }
        }
        if everything {
            text = parts.text.is_some();
            calls.iter_mut().for_each(|d| *d = true);
        } else if !ids.is_empty() {
            let hits = self.dropped_by_ids(&ids, iid, facets, parts.text.is_some())?;
            for comp in &ids {
                let Some(sets) = hits.get(&(comp.session_level, comp.ordinal)) else { continue };
                let rows = |row: &ArchiveRow| ArchivedRows::new(Dropped::Ids(RefIds(sets))).archived(row);
                if let Some(row) = &parts.text {
                    text |= rows(row);
                }
                for (done, row) in calls.iter_mut().zip(&parts.calls) {
                    *done |= rows(row);
                }
            }
        }
        let archived = (parts.text.is_none() || text) && calls.iter().all(|d| *d);
        let dropped_calls = facets.calls.iter().zip(&calls).filter(|(_, d)| **d).map(|(id, _)| id.clone()).collect();
        Ok(Verdict { archived, text, calls: dropped_calls })
    }

    /// Batched [`Self::verdict`] across a page's model message rows at `level`: prefetches the level's
    /// compactions once and resolves `DropMode::All` kept entries and `DropMode::Ids` dropped sets in
    /// batched queries instead of per-row queries.
    pub fn verdicts_batch(&mut self, level: usize, rows: &[(u64, &str, &Facets)]) -> rusqlite::Result<Vec<Verdict>> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let min_ordinal = rows.iter().map(|(ord, _, _)| *ord).min().unwrap_or(0);
        self.prefetch(level, min_ordinal)?;

        let mut per_row: Vec<(Vec<Compaction>, Vec<Compaction>)> = Vec::with_capacity(rows.len());
        let mut all_iids: Vec<&str> = Vec::new();
        let mut seen_all_iids: HashSet<&str> = HashSet::new();
        let mut all_comps_by_level: HashMap<usize, Vec<i64>> = HashMap::new();
        let mut seen_all_comps: HashSet<(usize, u64)> = HashSet::new();
        let clamp = |v: u64| v.min(i64::MAX as u64) as i64;

        for &(ordinal, iid, _) in rows {
            let (all, ids) = self.later_than(level, ordinal)?;
            if !all.is_empty() {
                if seen_all_iids.insert(iid) {
                    all_iids.push(iid);
                }
                for comp in &all {
                    if seen_all_comps.insert((comp.session_level, comp.ordinal)) {
                        all_comps_by_level.entry(comp.session_level).or_default().push(clamp(comp.ordinal));
                    }
                }
            }
            per_row.push((all, ids));
        }

        let mut kept_entries: HashMap<(usize, u64), HashSet<String>> = HashMap::new();
        if !all_iids.is_empty() {
            let iids_json = serde_json::to_string(&all_iids).expect("strings serialize");
            for (comp_level, comp_ordinals) in all_comps_by_level {
                let first = comp_ordinals.iter().copied().min().unwrap_or(0);
                let mut stmt = self.c.prepare_cached(BATCH_KEPT_ENTRY_SQL)?;
                let mut found = stmt.query(params![self.lineage[comp_level].session, iids_json, first])?;
                while let Some(r) = found.next()? {
                    let ord = r.get::<_, i64>(0)? as u64;
                    let iid: String = r.get(1)?;
                    kept_entries.entry((comp_level, ord)).or_default().insert(iid);
                }
            }
        }

        let mut parts_list = Vec::with_capacity(rows.len());
        let mut everything_flags = Vec::with_capacity(rows.len());
        let mut id_sessions: HashSet<usize> = HashSet::new();
        let mut msg_ids: Vec<&str> = Vec::new();
        let mut seen_msg_ids: HashSet<&str> = HashSet::new();
        let mut call_ids: Vec<&str> = Vec::new();
        let mut seen_call_ids: HashSet<&str> = HashSet::new();

        for (&(_, iid, facets), (all, ids)) in rows.iter().zip(&per_row) {
            let parts = facets.rows(iid);
            let everything = all.iter().any(|comp| !kept_entries.get(&(comp.session_level, comp.ordinal)).is_some_and(|kept| kept.contains(iid)));
            if !everything && !ids.is_empty() {
                for comp in ids {
                    id_sessions.insert(comp.session_level);
                }
                if parts.text.is_some() {
                    let mid = facets.id_of(iid);
                    if seen_msg_ids.insert(mid) {
                        msg_ids.push(mid);
                    }
                }
                for cid in &facets.calls {
                    if seen_call_ids.insert(cid.as_str()) {
                        call_ids.push(cid.as_str());
                    }
                }
            }
            parts_list.push(parts);
            everything_flags.push(everything);
        }

        let mut hits: HashMap<(usize, u64), IdSets> = HashMap::new();
        if !id_sessions.is_empty() {
            if !msg_ids.is_empty() {
                let msg_json = serde_json::to_string(&msg_ids).expect("strings serialize");
                for &j in &id_sessions {
                    let mut stmt = self.c.prepare_cached(BATCH_DROPPED_SQL)?;
                    let mut found = stmt.query(params![self.lineage[j].session, 0i64, msg_json])?;
                    while let Some(r) = found.next()? {
                        let id: String = r.get(0)?;
                        let ord = r.get::<_, i64>(1)? as u64;
                        hits.entry((j, ord)).or_default().messages.insert(id);
                    }
                }
            }
            if !call_ids.is_empty() {
                let call_json = serde_json::to_string(&call_ids).expect("strings serialize");
                for &j in &id_sessions {
                    let mut stmt = self.c.prepare_cached(BATCH_DROPPED_SQL)?;
                    let mut found = stmt.query(params![self.lineage[j].session, 1i64, call_json])?;
                    while let Some(r) = found.next()? {
                        let id: String = r.get(0)?;
                        let ord = r.get::<_, i64>(1)? as u64;
                        hits.entry((j, ord)).or_default().calls.insert(id);
                    }
                }
            }
        }

        let mut out = Vec::with_capacity(rows.len());
        for (((&(_, _, facets), parts), everything), (_, ids)) in rows.iter().zip(parts_list).zip(everything_flags).zip(per_row) {
            let mut text = false;
            let mut calls = vec![false; parts.calls.len()];
            if everything {
                text = parts.text.is_some();
                calls.iter_mut().for_each(|d| *d = true);
            } else if !ids.is_empty() {
                for comp in &ids {
                    let Some(sets) = hits.get(&(comp.session_level, comp.ordinal)) else { continue };
                    let rows_fn = |row: &ArchiveRow| ArchivedRows::new(Dropped::Ids(RefIds(sets))).archived(row);
                    if let Some(row) = &parts.text {
                        text |= rows_fn(row);
                    }
                    for (done, row) in calls.iter_mut().zip(&parts.calls) {
                        *done |= rows_fn(row);
                    }
                }
            }
            let archived = (parts.text.is_none() || text) && calls.iter().all(|d| *d);
            let dropped_calls = facets.calls.iter().zip(&calls).filter(|(_, d)| **d).map(|(id, _)| id.clone()).collect();
            out.push(Verdict { archived, text, calls: dropped_calls });
        }
        Ok(out)
    }
}
