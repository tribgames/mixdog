//! The history reads of a lineage: pages of rows and units, anchors, dividers, call results and compaction entries.

use super::*;
use crate::schema::record::Record;

/// One live history row of a page, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRow {
    pub session: String,
    pub ordinal: u64,
    pub iid: String,
    pub turn: Option<String>,
    pub form: Form,
    pub model: bool,
    pub pos: FramePos,
    pub frame_len: u64,
    /// The live amend whose body replaces the item's.
    pub amend: Option<(FramePos, u64)>,
    /// Every live amend of the row, oldest first (the last is `amend`): the bodies a reader folds when an amend's body
    /// extends the body before it (the store reads no body; the session's convention decides).
    pub amends: Vec<(FramePos, u64)>,
    /// A model message a compaction took out of the context: shown, but out of the
    /// context (1.4.5 `archived: true`). The rows the compaction kept are live.
    pub archived: bool,
    /// Its text row left the context (the message id is in a later compaction's identities,
    /// or the compaction takes every row before its divider).
    pub dropped_text: bool,
    /// The tool calls of this message that left the context. A message that lost only
    /// part of itself is not `archived`: the transcript shows these parts as archived rows.
    pub dropped_calls: Vec<String>,
    /// The compactions (oldest first) whose replacement kept this message: where its
    /// rewritten copies are. A kept message that lost part of itself shows that part as an
    /// archived row before the compaction's divider (1.4.5 `compactionArchiveProjection`:
    /// the copy before against the copy kept): copy 0 is this row, copy `n` is `kept[n-1]`.
    /// A dropped message (`archived`) is its newest copy, whole.
    pub kept: Vec<KeptCopy>,
    /// The display-only model-switch boundaries anchored on this row (the 1.4.5
    /// `meta.modelSwitches` of the message), in the order they were recorded: shown after
    /// the row's own items.
    pub model_switches: Vec<ModelSwitchEntry>,
    /// Where the row's turn stores its end (its `started` record's `end`), when not on a message of the turn: such
    /// a row shows no end of its own.
    pub end: Option<TurnEndForm>,
}

/// One rewritten copy of a message: entry `idx` of the replacement of the `compacted`
/// frame at `compaction`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptCopy {
    pub compaction: FramePos,
    pub frame_len: u64,
    pub idx: u32,
}

/// One live `Form::Message` row by the frame locations needed to read its body: one that may be a `user` message, of
/// [`SqliteStore::user_candidates_after_on_lane`], or one with words, of [`SqliteStore::said_after_on_lane`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserCandidateRow {
    pub session: String,
    pub ordinal: u64,
    pub pos: FramePos,
    pub frame_len: u64,
    pub amends: Vec<(FramePos, u64)>,
}

/// A stored body that can name rows by ids of its own: a reply's, or an amend's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamingFrame {
    /// The row its ids name: its own, or the one it amends.
    pub row: u64,
    pub pos: FramePos,
    pub frame_len: u64,
}

/// A `thread_ops` row: the op and the frame that carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadOp {
    pub method: String,
    pub payload_digest: String,
    pub state: crate::schema::record::OpState,
    pub pos: FramePos,
    pub frame_len: u64,
}

/// One level of a session's lineage: the session and, for a base, the end of the range
/// the child continues (`Base::end_ordinal_exclusive`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineageLevel {
    pub session: String,
    pub end: Option<u64>,
}

/// The sessions of a lineage: those a read over it concerns.
pub(super) fn levels(lineage: &[LineageLevel]) -> Vec<&str> {
    lineage.iter().map(|level| level.session.as_str()).collect()
}

/// Where the next older page starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageCursor {
    pub history_rev: u64,
    pub level: usize,
    pub before: u64,
}

/// Where the next newer page starts: the rows of lineage level `level` at or above `from`, then each newer level's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AfterCursor {
    pub history_rev: u64,
    pub level: usize,
    pub from: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchCursor {
    pub archived: bool,
    pub activity: f64,
    pub id_key: Vec<u8>,
}

impl SqliteStore {
    /// One page of visible live history, newest first, across the fork lineage
    /// (`lineage[0]` is the session, then its bases). At most `limit` rows and
    /// `PAGE_MAX_BYTES` of frames (at least one row). `cut` is the session's
    /// `Fold::base_cut`: base rows at or above it are not part of its history.
    pub async fn history_page(
        &self,
        lineage: Vec<LineageLevel>,
        cut: Option<u64>,
        cursor: Option<PageCursor>,
        limit: usize,
    ) -> Result<(Vec<HistoryRow>, Option<PageCursor>), DbError> {
        self.read_lineage(lineage, move |c, lineage| page_on(c, lineage, cut, cursor, limit)).await
    }

    /// Step 1 of a model-context read (`crate::context`, FORMAT.md §6.4), inside a job on
    /// the read lane: the next page of the context of `lineage` (`lineage[0]` the thread,
    /// then its bases; `cut` its `Fold::base_cut`) from `cursor` (`None`: the start), at
    /// most `limit` rows and `PAGE_MAX_BYTES` of frames (at least one row), with its frames
    /// read from `sessions/<session>/` under `sessions`.
    pub fn context_page_on_lane(
        &self,
        lane: &InLane<InteractiveIo>,
        sessions: &Path,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        cursor: Option<crate::context::ContextCursor>,
        limit: usize,
    ) -> Result<crate::context::ContextPage, crate::context::ContextError> {
        let (rows, next, missing) = self.with_of(&levels(lineage), |c| crate::context::rows_on(c, lineage, cut, cursor, limit))?;
        match missing {
            Some(damage) => Err(crate::log::ReadError::Damaged(damage).into()),
            None => crate::context::read_frames(lane, sessions, rows, next),
        }
    }

    /// [`Self::context_page_on_lane`] for a reader that takes what is readable: a row the log's damage took reads as
    /// [`crate::context::lost_body`].
    pub fn context_page_past_damage_on_lane(
        &self,
        lane: &InLane<InteractiveIo>,
        sessions: &Path,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        cursor: Option<crate::context::ContextCursor>,
        limit: usize,
    ) -> Result<crate::context::ContextPage, crate::context::ContextError> {
        let read = self.with_of(&levels(lineage), |c| crate::context::rows_on(c, lineage, cut, cursor, limit))?;
        crate::context::read_frames_past(lane, sessions, &lineage[0].session, read, |rows| {
            self.with_of(&levels(lineage), |c| {
                let mut facets = c.prepare_cached("SELECT facets FROM history WHERE session = ?1 AND ordinal = ?2")?;
                let mut roles = std::collections::HashMap::new();
                for (session, ordinal) in rows {
                    let held: Option<Option<String>> = facets.query_row(params![session, *ordinal as i64], |r| r.get(0)).optional()?;
                    let held: Option<serde_json::Value> = held.flatten().and_then(|facets| serde_json::from_str(&facets).ok());
                    if let Some(role) = held.as_ref().and_then(|facets| facets.get("role")).and_then(serde_json::Value::as_str) {
                        roles.insert((session.clone(), *ordinal), role.to_owned());
                    }
                }
                Ok(roles)
            })
        })
    }

    /// How many messages the model context of `lineage` holds: the rows of [`Self::context_page_on_lane`], counted
    /// from the index alone (no frame is read or parsed), so asking for the length of a context costs one index scan
    /// instead of the context's bytes. A history that changes under the scan starts it again.
    pub fn context_len_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
    ) -> Result<usize, crate::context::ContextError> {
        self.scan_context(lineage, cut, || 0, |len, rows| *len += rows.len())
    }

    /// The page [`Self::context_page_on_lane`] would return for the rows from the `skip`th on (`skip` counted as in
    /// [`Self::context_len_on_lane`]), as one page: the index is scanned for every row, but only those rows' frames are read.
    /// A history that changes under the scan starts it again.
    pub fn context_page_from_on_lane(
        &self,
        lane: &InLane<InteractiveIo>,
        sessions: &Path,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        skip: usize,
    ) -> Result<crate::context::ContextPage, crate::context::ContextError> {
        let (_, rows) = self.scan_context(
            lineage,
            cut,
            || (0usize, Vec::new()),
            |(seen, kept), rows| {
                let before = *seen;
                *seen += rows.len();
                kept.extend(rows.into_iter().skip(skip.saturating_sub(before)));
            },
        )?;
        crate::context::read_frames(lane, sessions, rows, None)
    }

    /// Every row of the model context of `lineage`, a page at a time into what `start` makes: one index scan. A history
    /// that changes under the scan starts it again from a fresh `start()`.
    pub(super) fn scan_context<A>(
        &self,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        start: impl Fn() -> A,
        mut page: impl FnMut(&mut A, Vec<crate::context::ContextRow>),
    ) -> Result<A, crate::context::ContextError> {
        const PAGE_ROWS: usize = 4096;
        'restart: loop {
            let (mut cursor, mut scanned) = (None, start());
            loop {
                match self.with_of(&levels(lineage), |c| crate::context::rows_on(c, lineage, cut, cursor, PAGE_ROWS)) {
                    Ok((rows, next, _)) => {
                        page(&mut scanned, rows);
                        match next {
                            Some(next) => cursor = Some(next),
                            None => return Ok(scanned),
                        }
                    }
                    Err(DbError::CursorStale) => continue 'restart,
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }

    /// `history_page` inside a job already on the read lane (the open's J2 window read).
    pub fn history_page_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        cursor: Option<PageCursor>,
        limit: usize,
    ) -> Result<(Vec<HistoryRow>, Option<PageCursor>), DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| page_on(c, lineage, cut, cursor, limit)))
    }

    /// [`Self::history_page_on_lane`] the other way: the rows from `cursor` on (the lineage's oldest row when none), oldest
    /// first, and where the next newer page starts (`None`: these reach the newest row).
    pub fn history_page_after_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        cursor: Option<AfterCursor>,
        limit: usize,
    ) -> Result<(Vec<HistoryRow>, Option<AfterCursor>), DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| page_after_on(c, lineage, cut, cursor, limit)))
    }

    /// Visible `Form::Message` rows of `lineage` from `cursor` on (oldest first) whose `facets`
    /// name `"user"` or are absent, stopping at `limit` rows without compaction or switch lookups.
    pub fn user_candidates_after_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        cursor: Option<AfterCursor>,
        limit: usize,
    ) -> Result<(Vec<UserCandidateRow>, Option<AfterCursor>), DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| candidates_after_on(c, USER_CANDIDATES_AFTER_SQL, lineage, cut, cursor, limit)))
    }

    /// Where the model rows `iids` of `lineage` are, oldest first, each as where [`Self::said_after_on_lane`] starts with it.
    pub fn said_places_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        iids: &[String],
    ) -> Result<Vec<AfterCursor>, DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| said_places_on(c, lineage, cut, iids)))
    }

    /// The user and assistant messages of the model with text, listed in the transcript or not, from `cursor` on (oldest
    /// first), at most `limit`. What lies between them, as the tools' results, is passed over in the index.
    pub fn said_after_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        cursor: AfterCursor,
        limit: usize,
    ) -> Result<(Vec<UserCandidateRow>, Option<AfterCursor>), DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| candidates_after_on(c, SAID_AFTER_SQL, lineage, cut, Some(cursor), limit)))
    }

    /// One page of occurrences, newest first: the rows of [`Self::history_page_on_lane`] and, with `boundaries`, the
    /// boundary of each compaction that lists a divider, at the compaction's own ordinal among them (as first or last
    /// occurrence of the lineage, and one directly after another, alike). A boundary counts for `limit` as a row does.
    pub fn unit_page_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        cursor: Option<PageCursor>,
        limit: usize,
        boundaries: bool,
    ) -> Result<(Vec<UnitRow>, Option<PageCursor>), DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| unit_page_on(c, lineage, cut, cursor, limit, boundaries)))
    }

    /// [`Self::unit_page_on_lane`] the other way: the occurrences from `cursor` on (the lineage's oldest when none),
    /// oldest first, and where the next newer page starts (`None`: these reach the newest occurrence).
    pub fn unit_page_after_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        cursor: Option<AfterCursor>,
        limit: usize,
        boundaries: bool,
    ) -> Result<(Vec<UnitRow>, Option<AfterCursor>), DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| unit_page_after_on(c, lineage, cut, cursor, limit, boundaries)))
    }

    /// Where the occurrence a position names is: the row `ids` or `alias` name ([`Self::history_anchor_on_lane`]),
    /// else the boundary of the compaction `boundary` (its `cid`). The cursor reads back from the occurrence, itself
    /// first; one level and `before - 1` is where a read on from it starts.
    pub fn unit_anchor_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        ids: &[String],
        alias: &str,
        boundary: Option<&str>,
    ) -> Result<Option<HistoryAnchor>, DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| unit_anchor_on(c, lineage, cut, ids, alias, boundary)))
    }

    /// [`Self::unit_page_on_lane`], as a job of the read pool.
    pub async fn unit_page(
        &self,
        lineage: Vec<LineageLevel>,
        cut: Option<u64>,
        cursor: Option<PageCursor>,
        limit: usize,
    ) -> Result<(Vec<UnitRow>, Option<PageCursor>), DbError> {
        self.read_lineage(lineage, move |c, lineage| unit_page_on(c, lineage, cut, cursor, limit, true)).await
    }

    /// [`Self::unit_page_after_on_lane`], as a job of the read pool.
    pub async fn unit_page_after(
        &self,
        lineage: Vec<LineageLevel>,
        cut: Option<u64>,
        cursor: Option<AfterCursor>,
        limit: usize,
    ) -> Result<(Vec<UnitRow>, Option<AfterCursor>), DbError> {
        self.read_lineage(lineage, move |c, lineage| unit_page_after_on(c, lineage, cut, cursor, limit, true)).await
    }

    /// [`Self::unit_anchor_on_lane`], as a job of the read pool.
    pub async fn unit_anchor(
        &self,
        lineage: Vec<LineageLevel>,
        cut: Option<u64>,
        ids: Vec<String>,
        boundary: Option<String>,
    ) -> Result<Option<HistoryAnchor>, DbError> {
        self.read_lineage(lineage, move |c, lineage| unit_anchor_on(c, lineage, cut, &ids, "", boundary.as_deref())).await
    }

    /// The stored result of each tool call of `calls` (`(ordinal of the record that shows the call, call id)`), oldest
    /// first: the last visible `tool` message after that record, in its turn, that answers the call before its id is used
    /// for another, in the call's own log or a later level's. A call's result is a message of the call's turn, so the lookup walks that turn's
    /// model rows after the call by `history_turn`, however many records of other turns lie between; a call with no
    /// stored result has no row. A call of no turn is answered within its run of turn-less rows, which the first row
    /// of a turn after it ends.
    pub fn call_results_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        calls: &[(u64, String)],
    ) -> Result<Vec<HistoryRow>, DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| call_results_on(c, lineage, cut, calls)))
    }

    /// For each of `names`, the visible rows that can show it as `(level, ordinal)`, oldest first. No index names a call: one walk of
    /// the index rows of the thread's model messages finds those of every name, and reads no log.
    pub fn row_places_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        names: &[RowNames],
    ) -> Result<Vec<Vec<(usize, u64)>>, DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| row_places_on(c, lineage, cut, names)))
    }

    /// The bodies of `session` whose aliases its index may lack, oldest first, at most [`PAGE_MAX_BYTES`] of frames (at least one):
    /// a build that knows fewer names of a row wrote fewer. None: its aliases are whole. Each is read and its names given to
    /// [`write_names`](Self::write_names), from where the next are named.
    pub fn naming_frames_on_lane(&self, _lane: &InLane<InteractiveIo>, session: &str) -> Result<Vec<NamingFrame>, DbError> {
        self.with_of(&[session], |c| naming_frames_on(c, session))
    }

    /// `turn_messages_on` inside a job already on the read lane.
    pub fn turn_messages_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        turns: &[String],
    ) -> Result<Vec<(bool, bool)>, DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| turn_messages_on(c, lineage, cut, turns)))
    }

    /// The turns of `session` that have not ended.
    pub fn running_turns_on_lane(&self, _lane: &InLane<InteractiveIo>, session: &str) -> Result<Vec<String>, DbError> {
        self.with_of(&[session], |c| {
            let mut stmt = c.prepare_cached("SELECT rid FROM turns WHERE session = ?1 AND phase = 'started' AND superseded_rev IS NULL")?;
            let turns = stmt.query_map([session], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
            Ok(turns)
        })
    }

    /// The history revision the index holds the rows of `lineage`'s thread at: the one its pages are of.
    pub fn history_rev_on_lane(&self, _lane: &InLane<InteractiveIo>, lineage: &[LineageLevel]) -> Result<u64, DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| Ok(history_rev_on(c, lineage)?)))
    }

    /// `anchor_on`, as a job of the read pool.
    pub async fn history_anchor(
        &self,
        lineage: Vec<LineageLevel>,
        cut: Option<u64>,
        ids: Vec<String>,
        alias: String,
    ) -> Result<Option<HistoryAnchor>, DbError> {
        self.read_lineage(lineage, move |c, lineage| anchor_on(c, lineage, cut, &ids, &alias)).await
    }

    /// `anchor_on` inside a job already on the read lane.
    pub fn history_anchor_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        ids: &[String],
        alias: &str,
    ) -> Result<Option<HistoryAnchor>, DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| anchor_on(c, lineage, cut, ids, alias)))
    }

    /// The live `compacted` frame whose replacement holds the entry `iid` (such as the
    /// summary, which has no history row), as the reader of `lineage` with `cut` sees it:
    /// its `ordinal` is that of a `model_switch` anchor on the entry (FORMAT.md §5.3). The
    /// newest such frame when later replacements kept the entry; `None` when no live one
    /// holds it.
    pub async fn compaction_entry(&self, lineage: Vec<LineageLevel>, cut: Option<u64>, iid: String) -> Result<Option<CompactionEntry>, DbError> {
        self.read_lineage(lineage, move |c, lineage| compaction_entry_on(c, lineage, cut, &iid)).await
    }

    /// `compaction_entry` inside a job already on the read lane.
    pub fn compaction_entry_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        iid: &str,
    ) -> Result<Option<CompactionEntry>, DbError> {
        self.with_of(&levels(lineage), |c| compaction_entry_on(c, lineage, cut, iid))
    }

    /// The message that began the turn of `session` a change record names by `checkpoint` (its `iid` or an alias), as it was
    /// sent, for one who looks back at a quiet moment; none where the index or the log cannot tell.
    pub fn turn_input_on_lane(&self, lane: &InLane<MaintenanceIo>, session: &str, checkpoint: &str) -> Result<Option<TurnInput>, DbError> {
        let found = self.with_of(&[session], |c| {
            Ok(c.prepare_cached(TURN_INPUT_SQL)?
                .query_row(params![session, checkpoint], |r| {
                    let texts = ["agent", "owner", "sourceType", "sourceName"].into_iter().enumerate();
                    let header = texts.map(|(at, key)| Ok((key, r.get::<_, Option<String>>(at)?))).collect::<rusqlite::Result<Vec<_>>>()?;
                    let pos = FramePos { ordinal: r.get::<_, i64>(4)? as u64, file_no: r.get(5)?, offset: r.get::<_, i64>(6)? as u64 };
                    Ok((header, pos, r.get::<_, i64>(7)? as u64, r.get::<_, Option<String>>(8)?))
                })
                .optional()?)
        })?;
        let Some((header, pos, len, turn)) = found else { return Ok(None) };
        let body = match crate::log::read_frame(lane, &self.shared.data.join("sessions").join(session), pos, len) {
            Ok(crate::schema::record::Record::Item(item)) => item.body,
            Ok(crate::schema::record::Record::Amend(amend)) => amend.body,
            _ => return Ok(None),
        };
        let crate::schema::blob::Slot::Inline(body) = body else { return Ok(None) };
        let mut told: serde_json::Map<_, _> = header.into_iter().filter_map(|(key, value)| Some((key.to_owned(), value?.into()))).collect();
        told.insert("id".to_owned(), session.into());
        Ok(Some(TurnInput { header: told, body, turn: turn.unwrap_or_default() }))
    }
}

impl SqliteStore {
    /// The log of `session` for one who looks back at a quiet moment: the files that are open stay so over the reads of a job.
    pub fn log_on_lane<'a>(&'a self, lane: &'a InLane<MaintenanceIo>, session: &'a str) -> SessionLog<'a> {
        SessionLog { store: self, lane, session, folder: self.shared.data.join("sessions").join(session), reader: crate::log::FrameReader::default() }
    }
}

/// What [`SqliteStore::log_on_lane`] opens.
pub struct SessionLog<'a> {
    store: &'a SqliteStore,
    lane: &'a InLane<MaintenanceIo>,
    session: &'a str,
    folder: std::path::PathBuf,
    reader: crate::log::FrameReader,
}

impl SessionLog<'_> {
    fn indexed<T>(&self, read: impl FnOnce(&Connection) -> Result<T, DbError>) -> Result<T, DbError> {
        self.store.with_of(&[self.session], read)
    }

    /// The header members a listing reads of the session, and its turns after the one named `after` and before `until`: at most
    /// `most`, so that a long session is read in portions. None where the index has no such session.
    pub fn turns(&self, (after, until): (&str, &str), most: usize) -> Result<Option<SessionTurns>, DbError> {
        let session = self.session;
        let found = self.indexed(|c| {
            let header = c
                .prepare_cached("SELECT source_fold,listed FROM sessions WHERE id=?1 AND deleted=0")?
                .query_row([session], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?)))
                .optional()?;
            let Some(header) = header else { return Ok(None) };
            let mut turns = c.prepare_cached(TURNS_SQL)?;
            let turns = turns.query_map(params![session, after, most as i64, until], |r| {
                Ok(TurnKept { turn: r.get(0)?, input: frame_at(r, 1)?, answers: r.get::<_, i64>(5)? as usize, completed: r.get(6)? })
            })?;
            Ok(Some((header, turns.collect::<rusqlite::Result<Vec<_>>>()?)))
        })?;
        let Some(((source_name, listed), turns)) = found else { return Ok(None) };
        let mut header: serde_json::Map<_, _> = listed.and_then(|listed| serde_json::from_str(&listed).ok()).unwrap_or_default();
        header.insert("id".to_owned(), session.into());
        header.insert("sourceName".to_owned(), source_name.into());
        Ok(Some(SessionTurns { header, turns }))
    }

    /// The messages the model wrote in `turn`, the oldest first.
    pub fn answers(&self, turn: &str) -> Result<Vec<MessageAt>, DbError> {
        self.indexed(|c| {
            let mut rows = c.prepare_cached(TURN_ANSWERS_SQL)?;
            Ok(rows.query_map([self.session, turn], |r| frame_at(r, 0))?.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// The ordinal of the first message of the last turn whose name is not after `turn`. 0 where the names do not tell in which
    /// order the turns came: one is not `dated`, or a later turn has an earlier name, as after the clock was set back.
    pub fn turn_by(&self, turn: &str, dated: impl Fn(&str) -> bool) -> Result<u64, DbError> {
        self.indexed(|c| {
            let mut turns = c.prepare_cached(TURN_BEGINS_SQL)?;
            let mut turns = turns.query([self.session])?;
            let (mut found, mut last) = (0, None);
            while let Some(row) = turns.next()? {
                let (name, began): (String, i64) = (row.get(0)?, row.get(1)?);
                if !dated(&name) || last.is_some_and(|last| last >= began) {
                    return Ok(0);
                }
                if name.as_str() <= turn {
                    found = began as u64;
                }
                last = Some(began);
            }
            Ok(found)
        })
    }

    /// The messages the model wrote from the record `from` on, amended ones once more as they became, the oldest first: at most
    /// `most`, with the name of the log their ordinals are of. None where the index has no such session whole.
    pub fn written(&self, from: u64, most: usize) -> Result<Option<(String, Vec<MessageAt>)>, DbError> {
        self.indexed(|c| {
            let log = "SELECT log_id FROM sessions WHERE id = ?1 AND deleted = 0 AND status = 'ok'";
            let Some(log) = c.prepare_cached(log)?.query_row([self.session], |r| r.get(0)).optional()? else { return Ok(None) };
            let mut rows = c.prepare_cached(WRITTEN_SQL)?;
            let rows = rows.query_map(params![self.session, clamp_i64(from), most as i64], |r| frame_at(r, 0))?;
            Ok(Some((log, rows.collect::<rusqlite::Result<Vec<_>>>()?)))
        })
    }

    /// `Null` for a message the log cannot tell, or keeps apart for its size.
    pub fn read(&mut self, MessageAt(pos, len): MessageAt) -> serde_json::Value {
        let body = match self.reader.read(self.lane, &self.folder, pos, len) {
            Ok(crate::schema::record::Record::Item(item)) => item.body,
            Ok(crate::schema::record::Record::Amend(amend)) => amend.body,
            _ => return serde_json::Value::Null,
        };
        if let crate::schema::blob::Slot::Inline(body) = body { body } else { serde_json::Value::Null }
    }

    /// How `turn` came to its end; none for one that did not by itself, or whose end is no record of its own.
    pub fn worked(&mut self, turn: &str) -> Result<Option<TurnWorked>, DbError> {
        let session = self.session;
        let mut end = None;
        // It is the last row or shortly before; the rest of a long turn is only read where it is not.
        for most in [1, 8, -1] {
            let shown = self.indexed(|c| {
                let mut shown = c.prepare_cached(TURN_SHOWN_SQL)?;
                Ok(shown.query_map(params![session, turn, most], |r| frame_at(r, 0))?.collect::<rusqlite::Result<Vec<_>>>()?)
            })?;
            let whole = most < 0 || (shown.len() as i64) < most;
            end = shown.into_iter().map(|at| (at.0, self.read(at))).find(|(_, row)| row["kind"] == "turndone");
            if whole || end.is_some() {
                break;
            }
        }
        let Some((ended, row)) = end.filter(|(_, row)| row["status"] == "done") else { return Ok(None) };
        let (Some(at), Some(ms)) = (row["at"].as_i64(), row["elapsedMs"].as_i64()) else { return Ok(None) };
        let tools = row["toolCount"].as_u64().is_some_and(|count| count > 0);
        if at >= WAITS_LEFT_OUT_SINCE {
            return Ok(Some(TurnWorked { at, ms: Some(ms), tools }));
        }
        let began = self.indexed(|c| Ok(c.prepare_cached(TURN_BEGAN_SQL)?.query_row([session, turn], |r| frame_at(r, 0)).optional()?))?;
        let Some(MessageAt(began, _)) = began else { return Ok(None) };
        let (mut started, mut asked, mut waits) = (None, HashMap::new(), Vec::new());
        let read = crate::log::records_between(self.lane, &self.folder, began, ended, &[br#"{"k":"run""#, br#"{"k":"approval""#], |record| match record {
            Record::Run(run) if run.rid.as_str() == turn && run.phase == RunPhase::Started => started = run.at,
            Record::Approval(ask) if ask.rid.as_str() == turn => match ask.phase {
                ApprovalPhase::Requested => {
                    asked.insert(ask.aid.as_str().to_owned(), ask.at);
                }
                ApprovalPhase::Decided | ApprovalPhase::Expired => waits.extend(asked.remove(ask.aid.as_str()).map(|since| (since, ask.at))),
            },
            _ => {}
        });
        waits.extend(asked.into_values().map(|since| (since, at)));
        let waited = waited(waits);
        let without_waits = read.is_ok() && started.is_some_and(|started| ms + waited <= at - started + WAITS_APART_MS);
        Ok(Some(TurnWorked { at, ms: without_waits.then_some(ms), tools }))
    }
}

/// The release of 1.5.8 (2026-12-20T17:53:57Z), from which on an end leaves out the waits on the person. What was asked in a turn
/// that ended before tells whether they are in.
const WAITS_LEFT_OUT_SINCE: i64 = 1_797_789_237_000;

/// The time an end leaves out as waits and that between the records of the questions are this far apart at the most.
const WAITS_APART_MS: i64 = 1000;

/// How long at least one of `waits` was open.
fn waited(mut waits: Vec<(i64, i64)>) -> i64 {
    waits.sort_unstable();
    let (mut sum, mut until) = (0, i64::MIN);
    for (from, to) in waits {
        sum += (to - from.max(until)).max(0);
        until = until.max(to);
    }
    sum
}

/// The message that began turn `?2`, as it was first written. The index is named, here and below: the planner otherwise walks
/// the whole session for each turn asked about.
const TURN_BEGAN_SQL: &str = "SELECT ordinal, file_no, frame_offset, frame_len FROM history INDEXED BY history_turn
     WHERE session = ?1 AND turn = ?2 AND model = 1 ORDER BY ordinal LIMIT 1";

const TURN_ANSWERS_SQL: &str = "SELECT ordinal, file_no, frame_offset, frame_len FROM history INDEXED BY history_turn
     WHERE session = ?1 AND turn = ?2 AND model = 1 AND json_extract(facets, '$.role') = 'assistant' ORDER BY ordinal";

const TURN_BEGINS_SQL: &str = "SELECT turn, min(ordinal) FROM history INDEXED BY history_turn
     WHERE session = ?1 AND model = 1 AND turn IS NOT NULL GROUP BY turn ORDER BY turn";

/// A row that does not tell its role may be the model's.
const WRITTEN_SQL: &str = "SELECT ordinal, file_no, frame_offset, frame_len FROM history
     WHERE session = ?1 AND ordinal >= ?2 AND model = 1 AND COALESCE(json_extract(facets, '$.role'), 'assistant') = 'assistant'
     UNION ALL SELECT a.ordinal, a.file_no, a.frame_offset, a.frame_len FROM amends a
     JOIN history h ON h.session = a.session AND h.ordinal = a.target_ordinal
     WHERE a.session = ?1 AND a.ordinal >= ?2 AND h.model = 1 AND COALESCE(json_extract(h.facets, '$.role'), 'assistant') = 'assistant'
     ORDER BY 1 LIMIT ?3";

/// The last `?3` rows of the completed turn `?2` that are no messages, the last first: its end is one of them.
const TURN_SHOWN_SQL: &str = "SELECT h.ordinal, h.file_no, h.frame_offset, h.frame_len FROM turns t
     CROSS JOIN history h ON h.session = t.session AND h.ordinal > t.started_ordinal AND h.ordinal < t.end_ordinal
     WHERE t.session = ?1 AND t.rid = ?2 AND t.phase = 'completed' AND h.turn = ?2 AND h.form = 1 ORDER BY h.ordinal DESC LIMIT ?3";

/// What [`SessionLog::worked`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnWorked {
    /// When it ended.
    pub at: i64,
    /// How long it was at work without its waits on the person. None where its end counts them in, as those stored before 1.5.8 do.
    pub ms: Option<i64>,
    /// A tool ran in it.
    pub tools: bool,
}

/// Where a message is in the log of its session, and how long its frame is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageAt(FramePos, u64);

impl MessageAt {
    pub fn ordinal(&self) -> u64 {
        self.0.ordinal
    }
}

/// In four columns from `first` on.
fn frame_at(r: &rusqlite::Row, first: usize) -> rusqlite::Result<MessageAt> {
    let pos = FramePos { ordinal: r.get::<_, i64>(first)? as u64, file_no: r.get(first + 1)?, offset: r.get::<_, i64>(first + 2)? as u64 };
    Ok(MessageAt(pos, r.get::<_, i64>(first + 3)? as u64))
}

/// The names of turns sort by the time they began.
const TURNS_SQL: &str = "SELECT t.turn,
        COALESCE(a.ordinal, h.ordinal), COALESCE(a.file_no, h.file_no), COALESCE(a.frame_offset, h.frame_offset), COALESCE(a.frame_len, h.frame_len),
        t.answers, EXISTS (SELECT 1 FROM turns r WHERE r.session = ?1 AND r.rid = t.turn AND r.phase = 'completed')
     FROM (SELECT turn, min(ordinal) AS ordinal, count(*) FILTER (WHERE json_extract(facets, '$.role') = 'assistant') AS answers
        FROM history WHERE session = ?1 AND model = 1 AND turn > ?2 AND turn < ?4 GROUP BY turn ORDER BY turn LIMIT ?3) t
     CROSS JOIN history h ON h.session = ?1 AND h.ordinal = t.ordinal
     LEFT JOIN amends a ON a.session = ?1 AND a.ordinal =
        (SELECT max(ordinal) FROM amends WHERE session = ?1 AND target_ordinal = h.ordinal)
     ORDER BY t.turn";

/// What [`SessionLog::turns`] found.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionTurns {
    pub header: serde_json::Map<String, serde_json::Value>,
    pub turns: Vec<TurnKept>,
}

/// A turn of a session.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnKept {
    pub turn: String,
    /// The message that began it, as it was sent.
    pub input: MessageAt,
    /// How many messages the model wrote in it.
    pub answers: usize,
    /// It came to its end by itself, so none of them is a part of one that broke off.
    pub completed: bool,
}

/// What [`SqliteStore::turn_input_on_lane`] found.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnInput {
    /// Whose the session is: `id`, `agent`, `owner`, `sourceType` and the folded `sourceName`.
    pub header: serde_json::Map<String, serde_json::Value>,
    pub body: serde_json::Value,
    /// The turn's own name; empty where it has none.
    pub turn: String,
}

/// The oldest model message named `?2`, read from its newest amend where it has one.
const TURN_INPUT_SQL: &str = "SELECT s.agent, json_extract(s.listed, '$.owner'), s.source_type, s.source_fold,
        COALESCE(a.ordinal, h.ordinal), COALESCE(a.file_no, h.file_no), COALESCE(a.frame_offset, h.frame_offset), COALESCE(a.frame_len, h.frame_len), h.turn
     FROM (SELECT ordinal FROM history WHERE session = ?1 AND iid = ?2
           UNION SELECT ordinal FROM history_alias WHERE session = ?1 AND alias = ?2) named
     CROSS JOIN history h ON h.session = ?1 AND h.ordinal = named.ordinal
     CROSS JOIN sessions s ON s.id = h.session
     LEFT JOIN amends a ON a.session = h.session AND a.ordinal =
        (SELECT max(ordinal) FROM amends WHERE session = h.session AND target_ordinal = h.ordinal)
     WHERE h.model = 1 AND s.deleted = 0 ORDER BY h.ordinal LIMIT 1";

/// The `compacted` frame holding a replacement entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionEntry {
    pub ordinal: u64,
    pub cid: String,
}

/// Newest level first: a session's own compactions follow its bases'.
pub(super) fn compaction_entry_on(c: &Connection, lineage: &[LineageLevel], cut: Option<u64>, iid: &str) -> Result<Option<CompactionEntry>, DbError> {
    for (i, level) in lineage.iter().enumerate() {
        let asof = level.end.map_or(i64::MAX, clamp_i64);
        let bound = crate::archive_index::level_bound(lineage, cut, i);
        let found = c
            .prepare_cached(COMPACTION_ENTRY_SQL)?
            .query_row(params![level.session, iid, asof, bound], |r| Ok(CompactionEntry { ordinal: r.get::<_, i64>(0)? as u64, cid: r.get(1)? }))
            .optional()?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

/// The newest `compacted` frame of session `?1` below `?4`, live as of `?3`, with a
/// replacement entry `?2`.
pub(crate) const COMPACTION_ENTRY_SQL: &str = "SELECT m.ordinal, c.cid FROM message_rows m
     JOIN compactions c ON c.session = m.session AND c.ordinal = m.ordinal
     WHERE m.session = ?1 AND m.iid = ?2 AND m.ver = m.ordinal AND m.ordinal < ?4
       AND (c.superseded_rev IS NULL OR c.superseded_rev >= ?3)
     ORDER BY m.ordinal DESC LIMIT 1";

/// One compaction divider of the display history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Divider {
    pub session: String,
    pub cid: String,
    /// The `compacted` frame.
    pub pos: FramePos,
    pub frame_len: u64,
    /// The divider precedes the first displayed row of `lineage[level]` with an ordinal at
    /// or above `boundary`.
    pub level: usize,
    pub boundary: u64,
    /// The compaction's `Date.now()` in milliseconds, when the record carries it.
    pub at: Option<i64>,
    /// The model-switch boundaries anchored on a replacement entry of this compaction (the
    /// 1.4.5 summary message's `meta.modelSwitches`, FORMAT.md §5.3): shown after the
    /// divider, by entry position, then oldest lineage level first, then record order.
    pub model_switches: Vec<ModelSwitchEntry>,
}

/// One occurrence of a transcript page: a history row, or the boundary of a compaction that lists a divider, at the
/// compaction's own record. Both have an ordinal of their log, so the occurrences of a lineage are in one order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnitRow {
    Item(HistoryRow),
    Boundary(Divider),
}

impl UnitRow {
    pub fn ordinal(&self) -> u64 {
        match self {
            UnitRow::Item(row) => row.ordinal,
            UnitRow::Boundary(divider) => divider.pos.ordinal,
        }
    }
}

pub(crate) fn clamp_i64(v: u64) -> i64 {
    v.min(i64::MAX as u64) as i64
}

/// The model-switch boundaries anchored on a replacement entry of the compaction at `ordinal` of `lineage[home]`: the
/// compaction's own log and each later level's up to its fork point, ordered by entry position, level, record.
pub(super) fn entry_switches(c: &Connection, lineage: &[LineageLevel], home: usize, ordinal: i64) -> Result<Vec<ModelSwitchEntry>, DbError> {
    let mut found = Vec::new();
    for (rank, holder) in lineage[..=home].iter().rev().enumerate() {
        let end = holder.end.map_or(i64::MAX, clamp_i64);
        let mut stmt = c.prepare_cached(ENTRY_SWITCHES_SQL)?;
        let rows = stmt.query_map(params![holder.session, ordinal, lineage[home].session, end], |s| {
            Ok(((s.get::<_, i64>(0)?, rank, s.get::<_, i64>(1)?), ModelSwitchEntry { provider: s.get(2)?, model_id: s.get(3)?, at: s.get(4)? }))
        })?;
        for row in rows {
            found.push(row?);
        }
    }
    found.sort_by_key(|(key, _)| *key);
    Ok(found.into_iter().map(|(_, entry)| entry).collect())
}

pub(super) fn dividers_on(c: &Connection, lineage: &[LineageLevel], cut: Option<u64>, level: usize, from: u64, to: u64) -> Result<Vec<Divider>, DbError> {
    // A divider sits at its compaction's own record (`archive_index::divider_place`): those of `level` in `[from, to)`
    // are that level's compactions there, which the query bounds, so a window asks for no compaction outside it.
    let Some(home) = lineage.get(level) else { return Ok(Vec::new()) };
    let asof = home.end.map_or(i64::MAX, clamp_i64);
    let to = clamp_i64(to).min(crate::archive_index::level_bound(lineage, cut, level));
    boundaries_on(c, lineage, level, (clamp_i64(from), to), asof, -1, false)
}

/// The boundaries of `lineage[level]`'s compactions that list a divider, with ordinals in `span` (`[from, to)`), live for
/// the reader at `asof`: at most `limit` of them (`-1`: all), oldest first or `newest_first`.
pub(super) fn boundaries_on(
    c: &Connection,
    lineage: &[LineageLevel],
    level: usize,
    span: (i64, i64),
    asof: i64,
    limit: i64,
    newest_first: bool,
) -> Result<Vec<Divider>, DbError> {
    let home = &lineage[level];
    let mut stmt = c.prepare_cached(if newest_first { BOUNDARIES_NEWEST_SQL } else { BOUNDARIES_SQL })?;
    let found = stmt
        .query_map(params![home.session, asof, span.0, span.1, limit], |r| {
            Ok((r.get::<_, i64>(0)?, (r.get::<_, u32>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?), r.get::<_, String>(4)?, r.get::<_, Option<i64>>(5)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::new();
    for (ordinal, (file_no, offset, len), cid, at) in found {
        let place = crate::archive_index::divider_place(level, ordinal as u64);
        out.push(Divider {
            session: home.session.clone(),
            cid,
            pos: FramePos { ordinal: ordinal as u64, file_no, offset: offset as u64 },
            frame_len: len as u64,
            level: place.0,
            boundary: place.1,
            at,
            model_switches: entry_switches(c, lineage, level, ordinal)?,
        });
    }
    Ok(out)
}

macro_rules! boundaries_sql {
    ($order:literal) => {
        concat!(
            "SELECT ordinal, file_no, frame_offset, frame_len, cid, at
     FROM compactions
     WHERE session = ?1 AND ordinal >= ?3 AND ordinal < ?4 AND silent = 0 AND (superseded_rev IS NULL OR superseded_rev >= ?2)
     ORDER BY ordinal ",
            $order,
            " LIMIT ?5"
        )
    };
}

/// The compactions of session `?1` in `[?3, ?4)` that list a divider, live for the reader at `?2`, oldest first, at most
/// `?5` (`-1`: all).
pub(crate) const BOUNDARIES_SQL: &str = boundaries_sql!("ASC");

/// [`BOUNDARIES_SQL`], newest first.
pub(crate) const BOUNDARIES_NEWEST_SQL: &str = boundaries_sql!("DESC");

/// The newest compaction `?2` of session `?1` below `?3` that lists a divider, live for the reader at `?4`.
pub(crate) const BOUNDARY_NAMED_SQL: &str = "SELECT ordinal FROM compactions INDEXED BY compactions_cid
     WHERE session = ?1 AND cid = ?2 AND ordinal < ?3 AND silent = 0 AND (superseded_rev IS NULL OR superseded_rev >= ?4)
     ORDER BY ordinal DESC LIMIT 1";

/// For each `(level, turn)`: whether a compaction took a model message of the turn out of the context, and whether one of
/// its messages is left, over every message of the turn the reader of `lineage` sees. A page shows a turn's end as the
/// whole history does, whichever of the turn's messages it holds itself.
///
/// The turn's messages are found by the turn (`history_turn`) in each level the reader sees, as the whole history keys
/// them: the lookup costs the turn's own messages, wherever in its log they lie and whatever ran before them. It ends
/// at the first message left: the answer is decided then.
pub(super) fn turn_messages_on(c: &Connection, lineage: &[LineageLevel], cut: Option<u64>, turns: &[String]) -> Result<Vec<(bool, bool)>, DbError> {
    let mut compactions = crate::archive_index::Compactions::new(c, lineage, cut);
    let mut out = Vec::with_capacity(turns.len());
    for turn in turns {
        let (mut gone, mut left) = (false, false);
        'levels: for (level, home) in lineage.iter().enumerate() {
            let (before, floor) = level_bounds(lineage, cut, level, u64::MAX);
            let mut stmt = c.prepare_cached(TURN_MESSAGES_SQL)?;
            let mut rows = stmt.query(params![home.session, clamp_i64(before), floor, turn])?;
            while let Some(r) = rows.next()? {
                let (ordinal, iid): (i64, String) = (r.get(0)?, r.get(1)?);
                let facets = r.get::<_, Option<String>>(3)?.and_then(|f| serde_json::from_str::<crate::message_facets::Facets>(&f).ok());
                let archived = match facets {
                    Some(facets) if r.get::<_, i64>(2)? != 1 => compactions.verdict(level, ordinal as u64, &iid, &facets)?.archived,
                    _ => false,
                };
                gone |= archived;
                left |= !archived;
                if left {
                    break 'levels;
                }
            }
        }
        out.push((gone, left));
    }
    Ok(out)
}

/// The lineage level whose visible range holds the history row at `ordinal`, and that row's turn.
pub(super) fn row_home(c: &Connection, lineage: &[LineageLevel], cut: Option<u64>, ordinal: u64) -> Result<Option<(usize, Option<String>)>, DbError> {
    for level in (0..lineage.len()).rev() {
        let (before, floor) = level_bounds(lineage, cut, level, u64::MAX);
        if ordinal >= before {
            continue;
        }
        let turn = c
            .prepare_cached("SELECT turn FROM history WHERE session = ?1 AND ordinal = ?2 AND (superseded_rev IS NULL OR superseded_rev >= ?3)")?
            .query_row(params![lineage[level].session, clamp_i64(ordinal), floor], |r| r.get::<_, Option<String>>(0))
            .optional()?;
        if let Some(turn) = turn {
            return Ok(Some((level, turn)));
        }
    }
    Ok(None)
}

/// A call whose stored result is looked for: a message in the background answers it at once and again when it ends, and the last counts.
struct AskedCall<'a> {
    id: &'a str,
    /// The id as a row's stored facets write it: a long turn's other rows are passed over by it, none of them decoded.
    written: String,
    shown_at: u64,
    answer: Option<(usize, HistoryRow)>,
    /// A later message makes a call of the same id.
    reused: bool,
    closed: bool,
}

impl<'a> AskedCall<'a> {
    fn new(id: &'a str, shown_at: u64) -> Self {
        AskedCall { id, written: serde_json::to_string(id).expect("a string encodes"), shown_at, answer: None, reused: false, closed: false }
    }
}

pub(super) fn call_results_on(c: &Connection, lineage: &[LineageLevel], cut: Option<u64>, calls: &[(u64, String)]) -> Result<Vec<HistoryRow>, DbError> {
    // One walk per turn that holds asked calls, from the oldest record that shows one.
    let mut walks: Vec<(usize, Option<String>, u64, Vec<AskedCall>)> = Vec::new();
    for (ordinal, call) in calls {
        let Some((level, turn)) = row_home(c, lineage, cut, *ordinal)? else { continue };
        match walks.iter_mut().find(|walk| walk.0 == level && walk.1 == turn) {
            Some(walk) => {
                walk.2 = walk.2.min(*ordinal);
                walk.3.push(AskedCall::new(call, *ordinal));
            }
            None => walks.push((level, turn, *ordinal, vec![AskedCall::new(call, *ordinal)])),
        }
    }
    let mut compactions = crate::archive_index::Compactions::new(c, lineage, cut);
    let mut found: Vec<(usize, HistoryRow)> = Vec::new();
    for (home, turn, after, mut asked) in walks {
        // The call's own log first, then each later level's, which continues it.
        let mut home_done = false;
        for level in (0..=home).rev() {
            if home_done || asked.iter().all(|call| call.closed) {
                break;
            }
            let (before, floor) = level_bounds(lineage, cut, level, u64::MAX);
            let from = if level == home { after + 1 } else { 0 };
            // Rows of no turn answer one another only within their run: it ends at the first row of a turn.
            let closed = match turn {
                Some(_) => None,
                None => c
                    .prepare_cached(TURNLESS_RUN_END_SQL)?
                    .query_row(params![lineage[level].session, clamp_i64(from), clamp_i64(before), floor], |r| r.get::<_, i64>(0))
                    .optional()?,
            };
            let before = closed.map_or(before, |end| end as u64);
            // A turn-less run that ended in this level does not continue in a later one.
            if closed.is_some() {
                home_done = true;
            }
            let mut stmt = c.prepare_cached(CALL_RESULTS_SQL)?;
            let mut rows = stmt.query(params![lineage[level].session, clamp_i64(before), floor, turn, clamp_i64(from), amend_bound(lineage, cut, level)])?;
            while let Some(r) = rows.next()? {
                let written = r.get_ref(12)?.as_str_or_null().map_err(rusqlite::Error::from)?.unwrap_or_default();
                if !asked.iter().any(|call| written.contains(&call.written)) {
                    continue;
                }
                let Ok(facets) = serde_json::from_str::<crate::message_facets::Facets>(written) else { continue };
                let ordinal = r.get::<_, i64>(0)? as u64;
                let named = |call: &&mut AskedCall| !call.closed && (level < home || call.shown_at < ordinal) && facets.calls.iter().any(|id| id == call.id);
                for call in asked.iter_mut().filter(named) {
                    if facets.role != "tool" {
                        // The id is another call's from here on, once this one is answered.
                        call.reused = true;
                        call.closed = call.answer.is_some();
                        continue;
                    }
                    let (frame, _) = row_frame(r)?;
                    call.answer = Some((level, history_row(c, lineage, level, floor, amend_bound(lineage, cut, level), &mut compactions, r, frame)?));
                    call.closed = call.reused;
                }
            }
        }
        found.extend(asked.into_iter().filter_map(|call| call.answer));
    }
    // Oldest first: the deepest level, then each level's rows in their order.
    found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.ordinal.cmp(&b.1.ordinal)));
    found.dedup_by(|a, b| a.0 == b.0 && a.1.ordinal == b.1.ordinal);
    Ok(found.into_iter().map(|(_, row)| row).collect())
}

pub(super) fn naming_frames_on(c: &Connection, session: &str) -> Result<Vec<NamingFrame>, DbError> {
    let from: Option<i64> = c
        .prepare_cached("SELECT max(ordinal) FROM history_alias WHERE session = ?1 AND alias = ?2")?
        .query_row(params![session, NAMES_WHOLE_BELOW], |r| r.get(0))?;
    let mut stmt = c.prepare_cached(NAMING_FRAMES_SQL)?;
    let mut rows = stmt.query(params![session, from.unwrap_or(0), APPEND_ROWS as i64])?;
    let (mut found, mut bytes) = (Vec::new(), 0u64);
    while let Some(r) = rows.next()? {
        let frame_len = r.get::<_, i64>(4)? as u64;
        bytes += frame_len;
        if bytes > PAGE_MAX_BYTES && !found.is_empty() {
            break;
        }
        let pos = FramePos { ordinal: r.get::<_, i64>(0)? as u64, file_no: r.get(2)?, offset: r.get::<_, i64>(3)? as u64 };
        found.push(NamingFrame { row: r.get::<_, i64>(1)? as u64, pos, frame_len });
    }
    Ok(found)
}

/// The visible replies and the amends of session `?1` from `?2` on, in the log's order: two walks of a key each, merged.
pub(crate) const NAMING_FRAMES_SQL: &str = "SELECT ordinal, ordinal, file_no, frame_offset, frame_len FROM history
     WHERE session = ?1 AND ordinal >= ?2 AND model = 1 AND visible = 1 AND (facets IS NULL OR json_extract(facets, '$.role') = 'assistant')
     UNION ALL
     SELECT ordinal, target_ordinal, file_no, frame_offset, frame_len FROM amends WHERE session = ?1 AND ordinal >= ?2
     ORDER BY 1 LIMIT ?3";

/// What can name a row: the ids of the records that can show it, an alias, and the calls it can be.
#[derive(Debug, Clone, Default)]
pub struct RowNames {
    pub ids: Vec<String>,
    pub alias: String,
    pub calls: Vec<String>,
}

pub(super) fn row_places_on(c: &Connection, lineage: &[LineageLevel], cut: Option<u64>, names: &[RowNames]) -> Result<Vec<Vec<(usize, u64)>>, DbError> {
    let mut calls: std::collections::HashMap<&str, Vec<usize>> = std::collections::HashMap::new();
    for (at, name) in names.iter().enumerate() {
        for call in &name.calls {
            calls.entry(call.as_str()).or_default().push(at);
        }
    }
    let mut found: Vec<Vec<(usize, u64)>> = vec![Vec::new(); names.len()];
    for level in (0..lineage.len()).rev() {
        let (before, floor) = level_bounds(lineage, cut, level, u64::MAX);
        let before = clamp_i64(before);
        let session = &lineage[level].session;
        let from: Vec<usize> = found.iter().map(Vec::len).collect();
        for (name, places) in names.iter().zip(&mut found) {
            let marks = (0..name.ids.len()).map(|i| format!("?{}", i + 4)).collect::<Vec<_>>().join(",");
            let mut args: Vec<&dyn rusqlite::ToSql> = vec![session, &before, &floor];
            args.extend(name.ids.iter().map(|id| id as &dyn rusqlite::ToSql));
            let ordinal = |r: &rusqlite::Row<'_>| Ok((level, r.get::<_, i64>(0)? as u64));
            let mut by_id = c.prepare_cached(&format!("SELECT h.ordinal {NAMED_BY_IID}({marks}) {NAMED_VISIBLE}"))?;
            for place in by_id.query_map(args.as_slice(), ordinal)? {
                places.push(place?);
            }
            if !name.alias.is_empty() {
                let mut by_alias = c.prepare_cached(&format!("SELECT h.ordinal {NAMED_BY_ALIAS} {NAMED_VISIBLE}"))?;
                for place in by_alias.query_map(params![session, before, floor, name.alias], ordinal)? {
                    places.push(place?);
                }
            }
        }
        if !calls.is_empty() {
            let mut stmt = c.prepare_cached(CALL_MESSAGES_SQL)?;
            let mut rows = stmt.query(params![session, before, floor])?;
            while let Some(r) = rows.next()? {
                let facets = r.get_ref(1)?.as_str().map_err(rusqlite::Error::from)?;
                let Ok(facets) = serde_json::from_str::<crate::message_facets::Facets>(facets) else { continue };
                if facets.role == "tool" {
                    continue;
                }
                let ordinal = r.get::<_, i64>(0)? as u64;
                for at in facets.calls.iter().filter_map(|call| calls.get(call.as_str())).flatten() {
                    found[*at].push((level, ordinal));
                }
            }
        }
        for (places, from) in found.iter_mut().zip(from) {
            places[from..].sort_unstable();
            places.dedup();
        }
    }
    Ok(found)
}

/// The messages that can make a call, oldest first.
pub(crate) const CALL_MESSAGES_SQL: &str = "SELECT ordinal, facets FROM history
     WHERE session = ?1 AND ordinal < ?2 AND model = 1 AND visible = 1 AND facets IS NOT NULL
       AND (superseded_rev IS NULL OR superseded_rev >= ?3)
     ORDER BY ordinal ASC";

/// [`PAGE_AFTER_SQL`] over the model rows of turn `?4` (`NULL`: the rows of no turn) from `?5` on. The index is named:
/// the walk costs the turn's own rows.
pub(crate) const CALL_RESULTS_SQL: &str = "SELECT h.ordinal, h.iid, h.turn, h.form, h.model, h.file_no, h.frame_offset, h.frame_len,
       a.ordinal, a.file_no, a.frame_offset, a.frame_len,
       h.facets, h.end_form
     FROM history h INDEXED BY history_turn LEFT JOIN amends a ON a.session = h.session AND a.ordinal = (SELECT max(x.ordinal) FROM amends x WHERE x.session = h.session
       AND x.target_ordinal = h.ordinal AND x.ordinal < ?6 AND (x.superseded_rev IS NULL OR x.superseded_rev >= ?6))
     WHERE h.session = ?1 AND h.turn IS ?4 AND h.ordinal < ?2 AND h.ordinal >= ?5 AND h.model = 1 AND h.visible = 1
       AND (h.superseded_rev IS NULL OR h.superseded_rev >= ?3)
     ORDER BY h.ordinal ASC";

/// The first live row of a turn in `[?2, ?3)` of session `?1`, judged at fork point `?4`: where a run of turn-less rows
/// that starts at `?2` ends. A walk of the log's own order, which stops at that row.
pub(crate) const TURNLESS_RUN_END_SQL: &str = "SELECT ordinal FROM history
     WHERE session = ?1 AND ordinal >= ?2 AND ordinal < ?3 AND turn IS NOT NULL
       AND (superseded_rev IS NULL OR superseded_rev >= ?4)
     ORDER BY ordinal ASC LIMIT 1";

/// `read` with the steps of every statement it runs on `c` counted for the reader's session
/// ([`read_count::take_steps`](crate::read_count::take_steps)): what a read costs its index, whichever statements serve
/// it, as the connection itself reports them.
#[cfg(any(test, feature = "test-support"))]
pub(super) fn counted<T>(c: &Connection, lineage: &[LineageLevel], read: impl FnOnce(&Connection) -> T) -> T {
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering::Relaxed;

    unsafe extern "C" fn step(steps: *mut std::ffi::c_void) -> std::ffi::c_int {
        // SAFETY: `steps` is the counter registered with this handler, which lives until the handler is removed.
        unsafe { &*steps.cast::<AtomicU64>() }.fetch_add(1, Relaxed);
        0
    }
    struct Removed<'a>(&'a Connection);
    impl Drop for Removed<'_> {
        fn drop(&mut self) {
            // SAFETY: the handle is this open connection's; a progress handler may be removed at any time.
            unsafe { rusqlite::ffi::sqlite3_progress_handler(self.0.handle(), 0, None, std::ptr::null_mut()) };
        }
    }
    let steps = AtomicU64::new(0);
    // SAFETY: the handle is this open connection's, used on this thread alone; SQLite calls `step` with the pointer given
    // here, once per step of a statement's program, only inside the statements `read` runs, and `removed` takes the
    // handler off before `steps` goes, on a panic too. No other progress handler is installed on a reader's connection.
    unsafe { rusqlite::ffi::sqlite3_progress_handler(c.handle(), 1, Some(step), std::ptr::from_ref(&steps).cast_mut().cast()) };
    let removed = Removed(c);
    let out = read(c);
    drop(removed);
    crate::read_count::add_steps(&lineage[0].session, steps.load(Relaxed));
    out
}

#[cfg(not(any(test, feature = "test-support")))]
pub(super) fn counted<T>(c: &Connection, _lineage: &[LineageLevel], read: impl FnOnce(&Connection) -> T) -> T {
    read(c)
}

pub(super) type Page = (Vec<HistoryRow>, Option<PageCursor>);

/// The rows of `lineage[level]` a reader sees below `before`: the exclusive ordinal bound (a child sees a base row unless a
/// rewind before the fork point superseded it) and the fork point its liveness is judged at.
pub(super) fn level_bounds(lineage: &[LineageLevel], cut: Option<u64>, level: usize, before: u64) -> (u64, i64) {
    let fork_end = lineage[level].end;
    let mut before = fork_end.map_or(before, |e| before.min(e));
    if level > 0
        && let Some(cut) = cut
    {
        before = before.min(cut);
    }
    (before, fork_end.map_or(i64::MAX, |e| e as i64))
}

/// The exclusive version bound of a level's amends: the fork point or cut a model context reads the level at ([`crate::context`]), none for the live level.
pub(super) fn amend_bound(lineage: &[LineageLevel], cut: Option<u64>, level: usize) -> i64 {
    clamp_i64(level_bounds(lineage, cut, level, u64::MAX).0)
}

/// Where the rows older than a row that a client's id names start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryAnchor {
    /// A page from here starts with the oldest row named by `ids` or `alias`, then runs older.
    pub cursor: PageCursor,
    /// How many visible rows `ids` or `alias` name. With several, the one a client's id means depends on how each shows it
    /// (a row's submission id takes the id before another row's item id does), which only the rows themselves tell.
    pub named: u64,
}

// Rows by an id, of a client's or of a record: the index of `iid` is named and the alias table leads its join. Left to itself the
// planner walks the level's primary key below `?2`, every row of the level, for each of the two.
const NAMED_BY_IID: &str = "FROM history h INDEXED BY history_iid WHERE h.session = ?1 AND h.iid IN ";
const NAMED_BY_ALIAS: &str = "FROM history_alias a CROSS JOIN history h ON h.session = a.session AND h.ordinal = a.ordinal
         WHERE a.session = ?1 AND a.alias = ?4";
const NAMED_VISIBLE: &str = "AND h.ordinal < ?2 AND h.visible = 1 AND (h.superseded_rev IS NULL OR h.superseded_rev >= ?3)";

/// The oldest visible row of the lineage whose `iid` is one of `ids` or that `alias` names, found by the indexes of `iid` and
/// of aliases, not by a walk of the history; `None` when no row is.
pub(super) fn anchor_on(c: &Connection, lineage: &[LineageLevel], cut: Option<u64>, ids: &[String], alias: &str) -> Result<Option<HistoryAnchor>, DbError> {
    if ids.is_empty() {
        return Ok(None);
    }
    let rev = history_rev_on(c, lineage)?;
    let marks = (0..ids.len()).map(|i| format!("?{}", i + 4)).collect::<Vec<_>>().join(",");
    let by_iid = format!("SELECT min(h.ordinal), count(*) {NAMED_BY_IID}({marks}) {NAMED_VISIBLE}");
    let by_alias = format!("SELECT min(h.ordinal), count(*) {NAMED_BY_ALIAS} {NAMED_VISIBLE}");
    let (mut found, mut named) = (None, 0u64);
    // The deepest level is the oldest: its first hit is the oldest row of all.
    for level in (0..lineage.len()).rev() {
        let (before, floor) = level_bounds(lineage, cut, level, u64::MAX);
        let before = clamp_i64(before);
        let session = &lineage[level].session;
        let by_name =
            c.prepare_cached(&by_alias)?.query_row(params![session, before, floor, alias], |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, i64>(1)?)))?;
        let mut args: Vec<&dyn rusqlite::ToSql> = vec![session, &before, &floor];
        args.extend(ids.iter().map(|id| id as &dyn rusqlite::ToSql));
        let by_id = c.prepare(&by_iid)?.query_row(args.as_slice(), |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, i64>(1)?)))?;
        named += (by_name.1 + by_id.1) as u64;
        if found.is_none() {
            found = by_name.0.into_iter().chain(by_id.0).min().map(|ordinal| (level, ordinal as u64));
        }
    }
    Ok(found.map(|(level, ordinal)| HistoryAnchor { cursor: PageCursor { history_rev: rev, level, before: ordinal + 1 }, named }))
}

/// [`anchor_on`] over the occurrences of a unit page: the row `ids` or `alias` name, as there; else, with `boundary`,
/// the boundary of the compaction with that `cid` (the newest the reader sees). A page from the cursor starts with the
/// occurrence named, then runs older.
pub(super) fn unit_anchor_on(
    c: &Connection,
    lineage: &[LineageLevel],
    cut: Option<u64>,
    ids: &[String],
    alias: &str,
    boundary: Option<&str>,
) -> Result<Option<HistoryAnchor>, DbError> {
    if let Some(row) = anchor_on(c, lineage, cut, ids, alias)? {
        return Ok(Some(row));
    }
    let Some(cid) = boundary else { return Ok(None) };
    let rev = history_rev_on(c, lineage)?;
    for level in 0..lineage.len() {
        let (before, floor) = level_bounds(lineage, cut, level, u64::MAX);
        let found: Option<i64> =
            c.prepare_cached(BOUNDARY_NAMED_SQL)?.query_row(params![lineage[level].session, cid, clamp_i64(before), floor], |r| r.get(0)).optional()?;
        if let Some(ordinal) = found {
            return Ok(Some(HistoryAnchor { cursor: PageCursor { history_rev: rev, level, before: ordinal as u64 + 1 }, named: 1 }));
        }
    }
    Ok(None)
}

pub(super) fn kept_copies(c: &Connection, session: &str, iid: &str, ordinal: u64, floor: i64) -> Result<Vec<KeptCopy>, DbError> {
    let mut copies = c.prepare_cached(KEPT_SQL)?;
    let found = copies.query_map(params![session, iid, ordinal as i64, floor], |k| {
        Ok(KeptCopy {
            compaction: FramePos { ordinal: k.get::<_, i64>(0)? as u64, file_no: k.get(1)?, offset: k.get::<_, i64>(2)? as u64 },
            frame_len: k.get::<_, i64>(3)? as u64,
            idx: k.get(4)?,
        })
    })?;
    let found = found.collect::<Result<_, _>>()?;
    Ok(found)
}

/// The model-switch boundaries anchored on the row: its own log's and each later level's up to its fork point, oldest level first.
pub(super) fn row_switches(c: &Connection, lineage: &[LineageLevel], level: usize, ordinal: u64, iid: &str) -> Result<Vec<ModelSwitchEntry>, DbError> {
    let mut model_switches = Vec::new();
    for holder in lineage[..=level].iter().rev() {
        let end = holder.end.map_or(i64::MAX, |e| e as i64);
        let mut stmt = c.prepare_cached(MODEL_SWITCHES_SQL)?;
        let found = stmt.query_map(params![holder.session, ordinal as i64, iid, end], |s| {
            Ok(ModelSwitchEntry { provider: s.get(0)?, model_id: s.get(1)?, at: s.get(2)? })
        })?;
        for entry in found {
            model_switches.push(entry?);
        }
    }
    Ok(model_switches)
}

/// Every live amend of row `?2` of session `?1` for a reader at the version bound `?3` (the bound the page's amend join
/// takes), oldest first.
pub(crate) const ROW_AMENDS_SQL: &str = "SELECT ordinal, file_no, frame_offset, frame_len FROM amends
     WHERE session = ?1 AND target_ordinal = ?2 AND ordinal < ?3 AND (superseded_rev IS NULL OR superseded_rev >= ?3)
     ORDER BY ordinal ASC";

/// [`ROW_AMENDS_SQL`] of row `ordinal` of `session` at the amend version bound `bound`.
pub(super) fn row_amends(c: &Connection, session: &str, ordinal: i64, bound: i64) -> Result<Vec<(FramePos, u64)>, DbError> {
    let mut stmt = c.prepare_cached(ROW_AMENDS_SQL)?;
    let rows = stmt.query_map(params![session, ordinal, bound], |a| {
        Ok((FramePos { ordinal: a.get::<_, i64>(0)? as u64, file_no: a.get(1)?, offset: a.get::<_, i64>(2)? as u64 }, a.get::<_, i64>(3)? as u64))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Batched counterpart to [`ROW_AMENDS_SQL`] across a page's amended `target_ordinal`s.
pub(crate) const BATCH_ROW_AMENDS_SQL: &str = "SELECT target_ordinal, ordinal, file_no, frame_offset, frame_len
     FROM amends INDEXED BY amends_target
     WHERE session = ?1
       AND target_ordinal IN (SELECT value FROM json_each(?2))
       AND ordinal < ?3 AND (superseded_rev IS NULL OR superseded_rev >= ?3)";

/// Whether session `?1` has any live compaction above `?2` and below `?3`: lets a page skip `BATCH_KEPT_SQL` when
/// no compaction follows its rows.
pub(crate) const HAS_COMPACTION_AFTER_SQL: &str = "SELECT 1 FROM compactions
     WHERE session = ?1 AND ordinal > ?2 AND ordinal < ?3
       AND (superseded_rev IS NULL OR superseded_rev >= ?3)
     LIMIT 1";

/// Batched counterpart to [`KEPT_SQL`] across a page's model-message `iid`s. The join order is fixed (`CROSS JOIN`):
/// left to itself the planner starts from the compactions, and probes each one after the page for each of its rows.
pub(crate) const BATCH_KEPT_SQL: &str = "SELECT m.iid, c.ordinal, c.file_no, c.frame_offset, c.frame_len, m.idx
     FROM message_rows m INDEXED BY message_rows_iid
     CROSS JOIN compactions c ON c.session = m.session AND c.ordinal = m.ordinal
     WHERE m.session = ?1
       AND m.iid IN (SELECT value FROM json_each(?2))
       AND m.ordinal > ?3 AND m.ordinal < ?4 AND m.ver = m.ordinal
       AND (m.superseded_rev IS NULL OR m.superseded_rev >= ?4)
       AND (c.superseded_rev IS NULL OR c.superseded_rev >= ?4)";

/// Batched counterpart to [`MODEL_SWITCHES_SQL`] over one page's `[?2, ?3]` anchor-ordinal range, in index order.
pub(crate) const BATCH_MODEL_SWITCHES_SQL: &str = "SELECT anchor_ordinal, anchor_iid, provider, model_id, at
     FROM model_switches INDEXED BY model_switches_anchor
     WHERE session = ?1 AND anchor_ordinal >= ?2 AND anchor_ordinal <= ?3 AND ordinal < ?4
     ORDER BY anchor_ordinal, ordinal";

pub(super) struct RawHistoryRow {
    pub(super) ordinal: u64,
    pub(super) iid: String,
    pub(super) turn: Option<String>,
    pub(super) form: Form,
    pub(super) model: bool,
    pub(super) pos: FramePos,
    pub(super) frame_len: u64,
    pub(super) amend: Option<(FramePos, u64)>,
    pub(super) facets: Option<crate::message_facets::Facets>,
    pub(super) end: Option<TurnEndForm>,
}

pub(super) enum PendingUnit {
    Boundary(Divider),
    Item(RawHistoryRow),
}

pub(super) fn raw_history_row(r: &rusqlite::Row<'_>, frame: RowFrame) -> rusqlite::Result<RawHistoryRow> {
    let (frame_len, amend) = frame;
    let ordinal = r.get::<_, i64>(0)? as u64;
    let iid: String = r.get(1)?;
    let turn: Option<String> = r.get(2)?;
    let form = if r.get::<_, i64>(3)? == 1 { Form::Display } else { Form::Message };
    let model: bool = r.get(4)?;
    let pos = FramePos { ordinal, file_no: r.get(5)?, offset: r.get::<_, i64>(6)? as u64 };
    let facets: Option<String> = r.get(12)?;
    let facets = if model && form == Form::Message { facets.and_then(|f| serde_json::from_str::<crate::message_facets::Facets>(&f).ok()) } else { None };
    let end = (r.get::<_, i64>(13)? == 1).then_some(TurnEndForm::Display);
    Ok(RawHistoryRow { ordinal, iid, turn, form, model, pos, frame_len, amend, facets, end })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn hydrate_page_units(
    c: &Connection,
    lineage: &[LineageLevel],
    level: usize,
    floor: i64,
    bound: i64,
    compactions: &mut crate::archive_index::Compactions<'_>,
    pending: Vec<PendingUnit>,
    out: &mut Vec<UnitRow>,
) -> Result<(), DbError> {
    let mut min_ord = u64::MAX;
    let mut max_ord = 0u64;
    let mut has_items = false;
    let mut min_model_ord = u64::MAX;
    let mut amend_ordinals: Vec<i64> = Vec::new();
    let mut verdicts: HashMap<usize, crate::archive_index::Verdict> = HashMap::new();
    let mut kept_by_iid: HashMap<String, Vec<KeptCopy>> = HashMap::new();

    let session = &lineage[level].session;
    {
        let mut model_iids: Vec<&str> = Vec::new();
        let mut seen_model_iids: HashSet<&str> = HashSet::new();
        let mut verdict_items: Vec<(usize, u64, &str, &crate::message_facets::Facets)> = Vec::new();

        for (idx, unit) in pending.iter().enumerate() {
            let PendingUnit::Item(row) = unit else { continue };
            has_items = true;
            min_ord = min_ord.min(row.ordinal);
            max_ord = max_ord.max(row.ordinal);
            if row.model && row.form == Form::Message {
                min_model_ord = min_model_ord.min(row.ordinal);
                if seen_model_iids.insert(row.iid.as_str()) {
                    model_iids.push(row.iid.as_str());
                }
                if let Some(facets) = row.facets.as_ref() {
                    verdict_items.push((idx, row.ordinal, row.iid.as_str(), facets));
                }
            }
            if row.amend.is_some() {
                amend_ordinals.push(clamp_i64(row.ordinal));
            }
        }

        if has_items {
            if !verdict_items.is_empty() {
                let batch_args: Vec<(u64, &str, &crate::message_facets::Facets)> =
                    verdict_items.iter().map(|&(_, ord, iid, facets)| (ord, iid, facets)).collect();
                let resolved = compactions.verdicts_batch(level, &batch_args)?;
                for ((idx, _, _, _), verdict) in verdict_items.into_iter().zip(resolved) {
                    verdicts.insert(idx, verdict);
                }
            }

            if !model_iids.is_empty() {
                let has_compaction =
                    c.prepare_cached(HAS_COMPACTION_AFTER_SQL)?.query_row(params![session, clamp_i64(min_model_ord), floor], |_| Ok(())).optional()?.is_some();
                if has_compaction {
                    let iids_json = serde_json::to_string(&model_iids).expect("strings serialize");
                    let mut stmt = c.prepare_cached(BATCH_KEPT_SQL)?;
                    let mut rows = stmt.query(params![session, iids_json, clamp_i64(min_model_ord), floor])?;
                    while let Some(k) = rows.next()? {
                        let iid: String = k.get(0)?;
                        kept_by_iid.entry(iid).or_default().push(KeptCopy {
                            compaction: FramePos { ordinal: k.get::<_, i64>(1)? as u64, file_no: k.get(2)?, offset: k.get::<_, i64>(3)? as u64 },
                            frame_len: k.get::<_, i64>(4)? as u64,
                            idx: k.get(5)?,
                        });
                    }
                    for copies in kept_by_iid.values_mut() {
                        copies.sort_by_key(|copy| copy.compaction.ordinal);
                    }
                }
            }
        }
    }

    if !has_items {
        for unit in pending {
            if let PendingUnit::Boundary(mark) = unit {
                out.push(UnitRow::Boundary(mark));
            }
        }
        return Ok(());
    }

    let mut switches_by_anchor: HashMap<(u64, String), Vec<ModelSwitchEntry>> = HashMap::new();
    for holder in lineage[..=level].iter().rev() {
        let end = holder.end.map_or(i64::MAX, |e| e as i64);
        let mut stmt = c.prepare_cached(BATCH_MODEL_SWITCHES_SQL)?;
        let mut rows = stmt.query(params![holder.session, clamp_i64(min_ord), clamp_i64(max_ord), end])?;
        while let Some(s) = rows.next()? {
            let anchor_ordinal = s.get::<_, i64>(0)? as u64;
            let anchor_iid: String = s.get(1)?;
            switches_by_anchor.entry((anchor_ordinal, anchor_iid)).or_default().push(ModelSwitchEntry {
                provider: s.get(2)?,
                model_id: s.get(3)?,
                at: s.get(4)?,
            });
        }
    }

    let mut amends_by_target: HashMap<u64, Vec<(FramePos, u64)>> = HashMap::new();
    if amend_ordinals.len() == 1 {
        let target = amend_ordinals[0];
        amends_by_target.insert(target as u64, row_amends(c, session, target, bound)?);
    } else if amend_ordinals.len() > 1 {
        let targets_json = serde_json::to_string(&amend_ordinals).expect("ordinals serialize");
        let mut stmt = c.prepare_cached(BATCH_ROW_AMENDS_SQL)?;
        let mut rows = stmt.query(params![session, targets_json, bound])?;
        while let Some(a) = rows.next()? {
            let target = a.get::<_, i64>(0)? as u64;
            amends_by_target
                .entry(target)
                .or_default()
                .push((FramePos { ordinal: a.get::<_, i64>(1)? as u64, file_no: a.get(2)?, offset: a.get::<_, i64>(3)? as u64 }, a.get::<_, i64>(4)? as u64));
        }
        for list in amends_by_target.values_mut() {
            list.sort_by_key(|(pos, _)| pos.ordinal);
        }
    }

    for (idx, unit) in pending.into_iter().enumerate() {
        match unit {
            PendingUnit::Boundary(mark) => out.push(UnitRow::Boundary(mark)),
            PendingUnit::Item(row) => {
                let verdict = verdicts.remove(&idx).unwrap_or_default();
                let kept = if row.model && row.form == Form::Message {
                    kept_by_iid
                        .get(&row.iid)
                        .map(|copies| copies.iter().filter(|copy| copy.compaction.ordinal > row.ordinal).cloned().collect())
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let model_switches = switches_by_anchor.remove(&(row.ordinal, row.iid.clone())).unwrap_or_default();
                let amends = amends_by_target.remove(&row.ordinal).unwrap_or_default();
                out.push(UnitRow::Item(HistoryRow {
                    session: session.clone(),
                    ordinal: row.ordinal,
                    iid: row.iid,
                    turn: row.turn,
                    form: row.form,
                    model: row.model,
                    pos: row.pos,
                    frame_len: row.frame_len,
                    amend: row.amend,
                    amends,
                    archived: verdict.archived,
                    dropped_text: verdict.text,
                    dropped_calls: verdict.calls,
                    kept,
                    model_switches,
                    end: row.end,
                }));
            }
        }
    }
    Ok(())
}

/// The history row of a `PAGE_SQL` row of `lineage[level]`; `frame` is its frame's length and live amend as read, at the
/// amend version bound `bound`.
#[allow(clippy::too_many_arguments)]
pub(super) fn history_row(
    c: &Connection,
    lineage: &[LineageLevel],
    level: usize,
    floor: i64,
    bound: i64,
    compactions: &mut crate::archive_index::Compactions<'_>,
    r: &rusqlite::Row<'_>,
    frame: (u64, Option<(FramePos, u64)>),
) -> Result<HistoryRow, DbError> {
    let (frame_len, amend) = frame;
    let ordinal = r.get::<_, i64>(0)? as u64;
    let iid: String = r.get(1)?;
    let form = if r.get::<_, i64>(3)? == 1 { Form::Display } else { Form::Message };
    let model: bool = r.get(4)?;
    let facets: Option<String> = r.get(12)?;
    let mut verdict = crate::archive_index::Verdict::default();
    if model
        && form == Form::Message
        && let Some(facets) = facets.and_then(|f| serde_json::from_str::<crate::message_facets::Facets>(&f).ok())
    {
        verdict = compactions.verdict(level, ordinal, &iid, &facets)?;
    }
    let session = &lineage[level].session;
    let kept = if model && form == Form::Message { kept_copies(c, session, &iid, ordinal, floor)? } else { Vec::new() };
    let model_switches = row_switches(c, lineage, level, ordinal, &iid)?;
    let amends = if amend.is_some() { row_amends(c, session, clamp_i64(ordinal), bound)? } else { Vec::new() };
    Ok(HistoryRow {
        session: session.clone(),
        ordinal,
        iid,
        turn: r.get(2)?,
        form,
        model,
        pos: FramePos { ordinal, file_no: r.get(5)?, offset: r.get::<_, i64>(6)? as u64 },
        frame_len,
        amend,
        amends,
        archived: verdict.archived,
        dropped_text: verdict.text,
        dropped_calls: verdict.calls,
        kept,
        model_switches,
        end: (r.get::<_, i64>(13)? == 1).then_some(TurnEndForm::Display),
    })
}

/// The history rows of a page read without boundaries.
pub(super) fn items_of(units: Vec<UnitRow>) -> Vec<HistoryRow> {
    units
        .into_iter()
        .filter_map(|unit| match unit {
            UnitRow::Item(row) => Some(row),
            UnitRow::Boundary(_) => None,
        })
        .collect()
}

pub(super) fn page_on(c: &Connection, lineage: &[LineageLevel], cut: Option<u64>, cursor: Option<PageCursor>, limit: usize) -> Result<Page, DbError> {
    let (units, next) = unit_page_on(c, lineage, cut, cursor, limit, false)?;
    Ok((items_of(units), next))
}

/// A row's frame length and live amend.
pub(super) type RowFrame = (u64, Option<(FramePos, u64)>);

/// The frame length and live amend of a `PAGE_SQL` row, and what the two cost a page's byte budget.
pub(super) fn row_frame(r: &rusqlite::Row<'_>) -> rusqlite::Result<(RowFrame, u64)> {
    let frame_len = r.get::<_, i64>(7)? as u64;
    let amend = match r.get::<_, Option<i64>>(8)? {
        Some(o) => Some((FramePos { ordinal: o as u64, file_no: r.get(9)?, offset: r.get::<_, i64>(10)? as u64 }, r.get::<_, i64>(11)? as u64)),
        None => None,
    };
    Ok(((frame_len, amend), frame_len + amend.map_or(0, |(_, l)| l)))
}

/// One page of occurrences, newest first: the history rows of [`history_page`](SqliteStore::history_page) and, with
/// `boundaries`, the boundary of each compaction that lists a divider, each at its own ordinal among them. A boundary
/// counts for `limit` as a row does and costs the byte budget nothing (its frame is not read). The cursor is the
/// ordinal the next older occurrence lies below, a row's or a boundary's alike.
pub(super) fn unit_page_on(
    c: &Connection,
    lineage: &[LineageLevel],
    cut: Option<u64>,
    cursor: Option<PageCursor>,
    limit: usize,
    boundaries: bool,
) -> Result<(Vec<UnitRow>, Option<PageCursor>), DbError> {
    let own = read_snapshot(c)?;
    let c: &Connection = own.as_deref().unwrap_or(c);
    let rev = history_rev_on(c, lineage)?;
    let mut cur = match cursor {
        Some(c) if c.history_rev != rev => return Err(DbError::CursorStale),
        Some(c) => c,
        None => PageCursor { history_rev: rev, level: 0, before: u64::MAX },
    };
    let mut out = Vec::new();
    let mut bytes = 0u64;
    let mut compactions = crate::archive_index::Compactions::new(c, lineage, cut);
    while cur.level < lineage.len() && out.len() < limit {
        let level = &lineage[cur.level];
        let (before, floor) = level_bounds(lineage, cut, cur.level, cur.before);
        let bound = amend_bound(lineage, cut, cur.level);
        let want = (limit - out.len()) as i64;
        let marks = if boundaries { boundaries_on(c, lineage, cur.level, (0, clamp_i64(before)), floor, want, true)? } else { Vec::new() };
        let marks_full = marks.len() as i64 == want;
        let mut marks = marks.into_iter().peekable();
        let mut stmt = c.prepare_cached(PAGE_SQL)?;
        let mut rows = stmt.query(params![level.session, clamp_i64(before), floor, want, bound])?;
        let mut got = 0;
        let mut stopped = false;
        let mut pending = Vec::new();
        while let Some(r) = rows.next()? {
            got += 1;
            #[cfg(any(test, feature = "test-support"))]
            crate::read_count::add(&lineage[0].session, 1);
            let ordinal = r.get::<_, i64>(0)? as u64;
            // The boundaries newer than the row come before it.
            while out.len() + pending.len() < limit
                && let Some(mark) = marks.next_if(|mark| mark.pos.ordinal > ordinal)
            {
                cur.before = mark.pos.ordinal;
                pending.push(PendingUnit::Boundary(mark));
            }
            let (frame, cost) = row_frame(r)?;
            if out.len() + pending.len() >= limit || (!(out.is_empty() && pending.is_empty()) && bytes + cost > PAGE_MAX_BYTES) {
                stopped = true;
                break;
            }
            bytes += cost;
            let raw = raw_history_row(r, frame)?;
            cur.before = raw.ordinal;
            pending.push(PendingUnit::Item(raw));
        }
        drop(rows);
        hydrate_page_units(c, lineage, cur.level, floor, bound, &mut compactions, pending, &mut out)?;
        if stopped {
            break;
        }
        if (got as i64) < want {
            // No row of the level is left: the boundaries left are older than every row of it.
            while out.len() < limit
                && let Some(mark) = marks.next()
            {
                cur.before = mark.pos.ordinal;
                out.push(UnitRow::Boundary(mark));
            }
            if marks.peek().is_none() && !marks_full {
                cur.level += 1;
                cur.before = u64::MAX;
            }
        }
    }
    let next = (cur.level < lineage.len()).then_some(cur);
    Ok((out, next))
}

pub(super) fn history_rev_on(c: &Connection, lineage: &[LineageLevel]) -> rusqlite::Result<u64> {
    let rev: i64 = c.prepare_cached("SELECT history_rev FROM sessions WHERE id = ?1")?.query_row([&lineage[0].session], |r| r.get(0)).optional()?.unwrap_or(0);
    Ok(rev as u64)
}

/// [`page_on`] from the other end: the rows from `cursor` on, oldest first (the deepest level is the oldest), under the
/// same row and byte limits.
pub(super) fn page_after_on(
    c: &Connection,
    lineage: &[LineageLevel],
    cut: Option<u64>,
    cursor: Option<AfterCursor>,
    limit: usize,
) -> Result<(Vec<HistoryRow>, Option<AfterCursor>), DbError> {
    let (units, next) = unit_page_after_on(c, lineage, cut, cursor, limit, false)?;
    Ok((items_of(units), next))
}

pub(super) fn candidates_after_on(
    c: &Connection,
    sql: &str,
    lineage: &[LineageLevel],
    cut: Option<u64>,
    cursor: Option<AfterCursor>,
    limit: usize,
) -> Result<(Vec<UserCandidateRow>, Option<AfterCursor>), DbError> {
    let rev = history_rev_on(c, lineage)?;
    let mut cur = match cursor {
        Some(c) if c.history_rev != rev => return Err(DbError::CursorStale),
        Some(c) => c,
        None => AfterCursor { history_rev: rev, level: lineage.len() - 1, from: 0 },
    };
    let mut out = Vec::new();
    let mut left = true;
    while left && out.len() < limit {
        let level = &lineage[cur.level];
        let (before, floor) = level_bounds(lineage, cut, cur.level, u64::MAX);
        let want = (limit - out.len()) as i64;
        let bound = amend_bound(lineage, cut, cur.level);
        let mut stmt = c.prepare_cached(sql)?;
        let mut rows = stmt.query(params![level.session, clamp_i64(before), floor, want, clamp_i64(cur.from), bound])?;
        let mut got = 0i64;
        while let Some(r) = rows.next()? {
            got += 1;
            #[cfg(any(test, feature = "test-support"))]
            crate::read_count::add(&lineage[0].session, 1);
            let ordinal = r.get::<_, i64>(0)? as u64;
            let pos = FramePos { ordinal, file_no: r.get(1)?, offset: r.get::<_, i64>(2)? as u64 };
            let frame_len = r.get::<_, i64>(3)? as u64;
            let has_amend: bool = r.get(4)?;
            let amends = if has_amend { row_amends(c, &level.session, clamp_i64(ordinal), bound)? } else { Vec::new() };
            cur.from = ordinal + 1;
            out.push(UserCandidateRow { session: level.session.clone(), ordinal, pos, frame_len, amends });
        }
        drop(rows);
        if got < want {
            match cur.level.checked_sub(1) {
                Some(newer) => (cur.level, cur.from) = (newer, 0),
                None => left = false,
            }
        }
    }
    Ok((out, left.then_some(cur)))
}

pub(super) fn said_places_on(c: &Connection, lineage: &[LineageLevel], cut: Option<u64>, iids: &[String]) -> Result<Vec<AfterCursor>, DbError> {
    let own = read_snapshot(c)?;
    let c: &Connection = own.as_deref().unwrap_or(c);
    let history_rev = history_rev_on(c, lineage)?;
    let mut places = Vec::new();
    for level in (0..lineage.len()).rev() {
        let (before, floor) = level_bounds(lineage, cut, level, u64::MAX);
        let mut stmt = c.prepare_cached(SAID_PLACE_SQL)?;
        let mut own = Vec::new();
        for iid in iids {
            let ordinals = stmt.query_map(params![lineage[level].session, clamp_i64(before), floor, iid], |r| r.get::<_, i64>(0))?;
            own.extend(ordinals.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        own.sort_unstable();
        own.dedup();
        places.extend(own.into_iter().map(|from| AfterCursor { history_rev, level, from: from as u64 }));
    }
    Ok(places)
}

/// [`unit_page_on`] from the other end: the occurrences from `cursor` on, oldest first, under the same limits.
pub(super) fn unit_page_after_on(
    c: &Connection,
    lineage: &[LineageLevel],
    cut: Option<u64>,
    cursor: Option<AfterCursor>,
    limit: usize,
    boundaries: bool,
) -> Result<(Vec<UnitRow>, Option<AfterCursor>), DbError> {
    let own = read_snapshot(c)?;
    let c: &Connection = own.as_deref().unwrap_or(c);
    let rev = history_rev_on(c, lineage)?;
    let mut cur = match cursor {
        Some(c) if c.history_rev != rev => return Err(DbError::CursorStale),
        Some(c) => c,
        None => AfterCursor { history_rev: rev, level: lineage.len() - 1, from: 0 },
    };
    let mut out = Vec::new();
    let mut bytes = 0u64;
    let mut compactions = crate::archive_index::Compactions::new(c, lineage, cut);
    let mut left = true;
    while left && out.len() < limit {
        let level = &lineage[cur.level];
        let (before, floor) = level_bounds(lineage, cut, cur.level, u64::MAX);
        let bound = amend_bound(lineage, cut, cur.level);
        let want = (limit - out.len()) as i64;
        let marks = if boundaries { boundaries_on(c, lineage, cur.level, (clamp_i64(cur.from), clamp_i64(before)), floor, want, false)? } else { Vec::new() };
        let marks_full = marks.len() as i64 == want;
        let mut marks = marks.into_iter().peekable();
        let mut stmt = c.prepare_cached(PAGE_AFTER_SQL)?;
        let mut rows = stmt.query(params![level.session, clamp_i64(before), floor, want, clamp_i64(cur.from), bound])?;
        let mut got = 0;
        let mut stopped = false;
        let mut pending = Vec::new();
        while let Some(r) = rows.next()? {
            got += 1;
            #[cfg(any(test, feature = "test-support"))]
            crate::read_count::add(&lineage[0].session, 1);
            let ordinal = r.get::<_, i64>(0)? as u64;
            // The boundaries older than the row come before it.
            while out.len() + pending.len() < limit
                && let Some(mark) = marks.next_if(|mark| mark.pos.ordinal < ordinal)
            {
                cur.from = mark.pos.ordinal + 1;
                pending.push(PendingUnit::Boundary(mark));
            }
            let (frame, cost) = row_frame(r)?;
            if out.len() + pending.len() >= limit || (!(out.is_empty() && pending.is_empty()) && bytes + cost > PAGE_MAX_BYTES) {
                stopped = true;
                break;
            }
            bytes += cost;
            let raw = raw_history_row(r, frame)?;
            cur.from = raw.ordinal + 1;
            pending.push(PendingUnit::Item(raw));
        }
        drop(rows);
        hydrate_page_units(c, lineage, cur.level, floor, bound, &mut compactions, pending, &mut out)?;
        if stopped {
            break;
        }
        if (got as i64) < want {
            // No row of the level is left: the boundaries left are newer than every row of it.
            while out.len() < limit
                && let Some(mark) = marks.next()
            {
                cur.from = mark.pos.ordinal + 1;
                out.push(UnitRow::Boundary(mark));
            }
            if marks.peek().is_none() && !marks_full {
                match cur.level.checked_sub(1) {
                    Some(newer) => (cur.level, cur.from) = (newer, 0),
                    None => left = false,
                }
            }
        }
    }
    Ok((out, left.then_some(cur)))
}

/// The live replacement copies (oldest compaction first) of message `?2` written after its
/// row at `?3`, as of `?4` (the fork point, else `i64::MAX`). The index is named: left to itself the planner walks the
/// primary key from `?3` to the session's end, every message row every later compaction kept, for each history row.
pub(crate) const KEPT_SQL: &str = "SELECT c.ordinal, c.file_no, c.frame_offset, c.frame_len, m.idx
     FROM message_rows m INDEXED BY message_rows_iid
     JOIN compactions c ON c.session = m.session AND c.ordinal = m.ordinal
     WHERE m.session = ?1 AND m.iid = ?2 AND m.ordinal > ?3 AND m.ordinal < ?4 AND m.ver = m.ordinal
       AND (m.superseded_rev IS NULL OR m.superseded_rev >= ?4)
       AND (c.superseded_rev IS NULL OR c.superseded_rev >= ?4) ORDER BY m.ordinal";

/// The model-switch boundaries in session `?1`'s log below `?4` anchored on row `?2` with
/// iid `?3`, in record order. The anchor's index is named, here and below: the planner otherwise walks every switch of
/// the session below `?4`, for each row asked about.
pub(crate) const MODEL_SWITCHES_SQL: &str = "SELECT provider, model_id, at FROM model_switches INDEXED BY model_switches_anchor
     WHERE session = ?1 AND anchor_ordinal = ?2 AND anchor_iid = ?3 AND ordinal < ?4 ORDER BY ordinal";

/// The model-switch boundaries in session `?1`'s log below `?4` anchored on a replacement
/// entry of session `?3`'s `compacted` frame at `?2`, with the entry's position.
pub(crate) const ENTRY_SWITCHES_SQL: &str = "SELECT min(m.idx), s.ordinal, s.provider, s.model_id, s.at
     FROM model_switches s INDEXED BY model_switches_anchor JOIN message_rows m ON m.session = ?3 AND m.ordinal = s.anchor_ordinal
       AND m.iid = s.anchor_iid
     WHERE s.session = ?1 AND s.anchor_ordinal = ?2 AND s.ordinal < ?4 GROUP BY s.ordinal";

/// One history page level: visible rows below `?2`, live for the reader at `?3`.
pub(crate) const PAGE_SQL: &str = "SELECT h.ordinal, h.iid, h.turn, h.form, h.model, h.file_no, h.frame_offset, h.frame_len,
       a.ordinal, a.file_no, a.frame_offset, a.frame_len,
       h.facets, h.end_form
     FROM history h LEFT JOIN amends a ON a.session = h.session AND a.ordinal = (SELECT max(x.ordinal) FROM amends x WHERE x.session = h.session
       AND x.target_ordinal = h.ordinal AND x.ordinal < ?5 AND (x.superseded_rev IS NULL OR x.superseded_rev >= ?5))
     WHERE h.session = ?1 AND h.ordinal < ?2 AND h.visible = 1
       AND (h.superseded_rev IS NULL OR h.superseded_rev >= ?3)
     ORDER BY h.ordinal DESC LIMIT ?4";

/// The visible model rows of turn `?4` below `?2` of a level, live for the reader at `?3`. The index is named: it is the
/// one whose cost is the turn's rows, and a plan over the level's rows is the cost this statement must never have.
pub(crate) const TURN_MESSAGES_SQL: &str = "SELECT h.ordinal, h.iid, h.form, h.facets FROM history h INDEXED BY history_turn
     WHERE h.session = ?1 AND h.turn = ?4 AND h.ordinal < ?2 AND h.model = 1 AND h.visible = 1
       AND (h.superseded_rev IS NULL OR h.superseded_rev >= ?3)";

/// [`PAGE_SQL`] the other way: the level's visible rows from `?5` on, oldest first.
pub(crate) const PAGE_AFTER_SQL: &str = "SELECT h.ordinal, h.iid, h.turn, h.form, h.model, h.file_no, h.frame_offset, h.frame_len,
       a.ordinal, a.file_no, a.frame_offset, a.frame_len,
       h.facets, h.end_form
     FROM history h LEFT JOIN amends a ON a.session = h.session AND a.ordinal = (SELECT max(x.ordinal) FROM amends x WHERE x.session = h.session
       AND x.target_ordinal = h.ordinal AND x.ordinal < ?6 AND (x.superseded_rev IS NULL OR x.superseded_rev >= ?6))
     WHERE h.session = ?1 AND h.ordinal < ?2 AND h.ordinal >= ?5 AND h.visible = 1
       AND (h.superseded_rev IS NULL OR h.superseded_rev >= ?3)
     ORDER BY h.ordinal ASC LIMIT ?4";

/// The rows of [`SqliteStore::said_after_on_lane`] of a level from `?5` on, with whether any live amend exists.
pub(crate) const SAID_AFTER_SQL: &str = "SELECT h.ordinal, h.file_no, h.frame_offset, h.frame_len,
       EXISTS(SELECT 1 FROM amends x WHERE x.session = h.session AND x.target_ordinal = h.ordinal
         AND x.ordinal < ?6 AND (x.superseded_rev IS NULL OR x.superseded_rev >= ?6))
     FROM history h
     WHERE h.session = ?1 AND h.ordinal < ?2 AND h.ordinal >= ?5 AND h.form = 0 AND h.model = 1
       AND (h.superseded_rev IS NULL OR h.superseded_rev >= ?3)
       AND (h.facets IS NULL OR (json_extract(h.facets, '$.role') IN ('user', 'assistant') AND json_extract(h.facets, '$.text') = 1))
     ORDER BY h.ordinal ASC LIMIT ?4";
/// The model rows `?4` of a level below `?2`, live for the reader at `?3`.
pub(crate) const SAID_PLACE_SQL: &str = "SELECT ordinal FROM history INDEXED BY history_iid
     WHERE session = ?1 AND iid = ?4 AND ordinal < ?2 AND form = 0 AND model = 1 AND (superseded_rev IS NULL OR superseded_rev >= ?3)";

/// Visible `Form::Message` rows from `?5` on that may be `user` messages (`facets` names `user` or
/// is absent), oldest first, with whether any live amend exists.
pub(crate) const USER_CANDIDATES_AFTER_SQL: &str = "SELECT h.ordinal, h.file_no, h.frame_offset, h.frame_len,
       EXISTS(SELECT 1 FROM amends x WHERE x.session = h.session AND x.target_ordinal = h.ordinal
         AND x.ordinal < ?6 AND (x.superseded_rev IS NULL OR x.superseded_rev >= ?6))
     FROM history h
     WHERE h.session = ?1 AND h.ordinal < ?2 AND h.ordinal >= ?5 AND h.visible = 1
       AND (h.superseded_rev IS NULL OR h.superseded_rev >= ?3)
       AND h.form = 0
       AND (h.facets IS NULL OR json_extract(h.facets, '$.role') = 'user')
     ORDER BY h.ordinal ASC LIMIT ?4";
