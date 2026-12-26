//! Projecting logs into the index: the migration's projector, the rebuild's, the repairs owed at open and the adoption of a session published behind a serving core.

use super::*;

/// The production `IndexProjector` of the migration (WP-MIGRATE `index.rs`): projects the
/// verified `sessions` of data dir `data` into a new index database at `db` (absent
/// before the call; closed, without WAL, after it). Each log is read forward from its
/// `session` frame and folded in memory, frames are written in the writer's bounded
/// transactions, and the catalog row (`summary::catalog_row`) is written clean.
/// A log that cannot be read to its end is a damaged session (FORMAT.md §3.4, §8.2): the
/// frames before the failure stay projected, and a log without a readable `session` frame
/// keeps only an unlisted row carrying its damage. Only an index write error fails the call.
/// Blocking: the migration runs it on its own thread before the runtime starts.
pub fn project_index(data: &Path, db: &Path, sessions: &[String]) -> Result<(), String> {
    project_into(data, db, sessions, INDEX_DDL, None)
}

/// [`project_index`] with the DDL the new database is created by (the generation it sets), and the progress it reports.
pub(super) fn project_into(data: &Path, db: &Path, sessions: &[String], ddl: &str, progress: Option<&RebuildProgress>) -> Result<(), String> {
    let mut conn = open_writer(db, Some(ddl)).map_err(|e| e.to_string())?;
    // The database is used only once it is whole (its caller flushes the file, then publishes it), so no commit before the
    // last has to outlive a power loss. Flushed at every commit, a quarter of a rebuild was the wait for the device.
    conn.pragma_update(None, "synchronous", "OFF").map_err(|e| e.to_string())?;
    let heads = project_sessions(&mut conn, data, sessions, progress)?;
    // Forks projected before their base wait on it: finish their views, then rebuild the
    // rows that were held back.
    loop {
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let step = crate::message_index::view_step(&tx, STEP_ROWS).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        if step == crate::message_index::Step::Idle {
            break;
        }
    }
    let labels = PlaceholderLabels::default();
    for (held, damage) in heads {
        let head = held.head()?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        upsert(&tx, &head, DirtyMark::Clear, &labels, None).map_err(|e| e.to_string())?;
        if let Some(damage) = damage {
            set_status_on(&tx, &head.session, SessionStatus::Damaged, Some(&damage)).map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
    }
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).map_err(|e| e.to_string())?;
    conn.pragma_update(None, "journal_mode", "DELETE").map_err(|e| e.to_string())?;
    Ok(())
}

/// What the reader of one session's log hands the index writer, in the order `project_session` makes it.
pub(super) enum Projected {
    Started(CatalogHead),
    Frames(String, Vec<ProjectedFrame>),
    /// The log is read as far as it goes: the session's row, and its damage.
    Read(CatalogHead, Option<String>),
}

/// How many messages of one session wait for the index writer: a reader ahead of it holds this many read chunks.
pub(super) const HANDOFF_DEPTH: usize = 2;

/// A log reader's way to the index writer of a rebuild.
pub(super) struct Handoff(mpsc::SyncSender<Projected>);

impl Handoff {
    /// The writer left only by failing, and its error is the rebuild's.
    pub(super) fn send(&self, message: Projected) -> Result<(), String> {
        self.0.send(message).map_err(|_| "the index writer stopped".to_owned())
    }
}

impl ProjectTo for Handoff {
    fn started(&mut self, head: &CatalogHead) -> Result<(), String> {
        self.send(Projected::Started(head.clone()))
    }

    fn frames(&mut self, session: &str, frames: Vec<ProjectedFrame>) -> Result<(), String> {
        self.send(Projected::Frames(session.to_owned(), frames))
    }
}

#[allow(clippy::disallowed_methods, reason = "blocking by contract: the caller is a maintenance lane job or the migration's own thread")]
pub(super) fn project_sessions(
    conn: &mut Connection,
    data: &Path,
    sessions: &[String],
    progress: Option<&RebuildProgress>,
) -> Result<Vec<(HeldHead, Option<String>)>, String> {
    if let Some(progress) = progress {
        progress.begin(sessions.len());
    }
    let (senders, receivers): (Vec<_>, Vec<_>) = sessions.iter().map(|_| mpsc::sync_channel(HANDOFF_DEPTH)).unzip();
    let work = Mutex::new(sessions.iter().zip(senders));
    let cores = std::thread::available_parallelism().map_err(|e| format!("the number of cores could not be read: {e}"))?;
    let readers = usize::from(cores).min(sessions.len());
    std::thread::scope(|scope| {
        for _ in 0..readers {
            scope.spawn(|| {
                let blobs = crate::blobs::BlobStore::new(data);
                loop {
                    let Some((id, sender)) = work.lock().unwrap_or_else(std::sync::PoisonError::into_inner).next() else { return };
                    let dir = data.join("sessions").join(id);
                    let mut to = Handoff(sender);
                    let mut fold = None;
                    let Ok(read) = project_session(&mut to, &dir, &blobs, &mut fold, None) else { return };
                    let damage = read.err().map(|(error, at)| damage_text(&dir, at, &error));
                    let head = fold.as_ref().map_or_else(|| unreadable_head(id), CatalogHead::of);
                    if to.send(Projected::Read(head, damage)).is_err() {
                        return;
                    }
                    if let Some(progress) = progress {
                        progress.advance();
                    }
                }
            });
        }
        let mut heads = Vec::with_capacity(sessions.len());
        for (id, receiver) in sessions.iter().zip(receivers) {
            loop {
                let message = receiver.recv().map_err(|_| format!("{id}: its log's reader stopped"))?;
                match message {
                    Projected::Started(head) => ProjectTo::started(&mut *conn, &head),
                    Projected::Frames(session, frames) => ProjectTo::frames(&mut *conn, &session, frames),
                    Projected::Read(head, damage) => {
                        heads.push((HeldHead::of(&head), damage));
                        break;
                    }
                }
                .map_err(|e| format!("{id}: {e}"))?;
            }
        }
        Ok(heads)
    })
}

/// A session's row input, held from its read to the rebuild's last step: the header as JSON text. Decoded, the headers of
/// a large profile (tool catalogs of hundreds of KB in each) were most of the 6.2 GiB a rebuild of 2,829 sessions held.
pub(super) struct HeldHead {
    pub(super) session: String,
    pub(super) log_id: String,
    pub(super) base_session: Option<String>,
    pub(super) header: Vec<u8>,
}

impl HeldHead {
    pub(super) fn of(head: &CatalogHead) -> HeldHead {
        HeldHead {
            session: head.session.clone(),
            log_id: head.log_id.clone(),
            base_session: head.base_session.clone(),
            header: serde_json::to_vec(&head.header).expect("a header encodes"),
        }
    }

    /// The head as it was read: a JSON value decodes back to itself. The header was folded from records each read under
    /// the parser's nesting limit, and holds them deeper than any one of them (a stopped run's body under `owedStops`), so
    /// it is decoded with no limit of its own.
    pub(super) fn head(self) -> Result<CatalogHead, String> {
        use serde::Deserialize as _;
        let mut de = serde_json::Deserializer::from_slice(&self.header);
        de.disable_recursion_limit();
        let header = crate::schema::shared_header::SharedHeader::deserialize(&mut de)
            .and_then(|header| de.end().map(|()| header))
            .map_err(|e| format!("{}: the held header: {e}", self.session))?;
        Ok(CatalogHead { session: self.session, log_id: self.log_id, base_session: self.base_session, header })
    }
}

#[cfg(test)]
mod held_head_tests {
    use super::*;

    /// A held header decodes to the header that was read: key order, numbers and escapes included.
    #[test]
    fn a_held_head_decodes_to_the_head_it_holds() {
        let header = serde_json::json!({"z": 1, "a": [0.1, 1e300, -0.0, 18446744073709551615u64, -9007199254740993i64], "\"q\"": "é\u{1F600}\n", "o": {"b": null, "a": true}});
        let head = CatalogHead {
            session: "sess_a".into(),
            log_id: "l".into(),
            base_session: Some("sess_b".into()),
            header: header.as_object().unwrap().clone().into(),
        };
        let back = HeldHead::of(&head).head().unwrap();
        assert_eq!(back, head);
        assert_eq!(back.header.keys().collect::<Vec<_>>(), head.header.keys().collect::<Vec<_>>());
    }

    /// A stopped run's body read at the deepest nesting one record may hold is folded under `owedStops`, deeper than any
    /// record: the held header still decodes to it, so the rebuild writes the row it wrote from the folded header.
    #[test]
    fn a_header_deeper_than_any_one_record_is_held_and_decoded_whole() {
        let mut nested = serde_json::json!(1);
        for _ in 0..126 {
            nested = serde_json::Value::Array(vec![nested]);
        }
        let body_text = serde_json::to_string(&serde_json::json!({ "deep": nested })).unwrap();
        let body: serde_json::Value = serde_json::from_str(&body_text).expect("a record body within the parser's limit");
        let mut header = serde_json::Map::new();
        header.insert("title".into(), serde_json::json!("t"));
        crate::work_stops::apply(&mut header, "stop_1", crate::schema::record::WorkStopPhase::Stopped, Some(&body));
        let head = CatalogHead { session: "sess_a".into(), log_id: "l".into(), base_session: None, header: header.into() };
        let held = HeldHead::of(&head);
        assert!(serde_json::from_slice::<serde_json::Value>(&held.header).is_err(), "the folded header is past one record's limit");
        assert_eq!(held.head().unwrap(), head);
    }
}

/// Why a log stopped before its end, and the damaged frame when the reader names it.
pub(super) type LogFailure = (String, Option<crate::log::Damage>);

/// Where `project_session` writes: the index connection of a rebuild, or the writer thread
/// (the reconcile of an open index).
pub(super) trait ProjectTo {
    /// The log's `session` frame was folded: a rebuild writes the row before its frames.
    fn started(&mut self, head: &CatalogHead) -> Result<(), String>;
    fn frames(&mut self, session: &str, frames: Vec<ProjectedFrame>) -> Result<(), String>;
}

impl ProjectTo for Connection {
    fn started(&mut self, head: &CatalogHead) -> Result<(), String> {
        let tx = self.transaction().map_err(|e| e.to_string())?;
        upsert(&tx, head, DirtyMark::Clear, &PlaceholderLabels::default(), None).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    fn frames(&mut self, session: &str, frames: Vec<ProjectedFrame>) -> Result<(), String> {
        apply_all(self, session, &frames).map_err(|e| e.to_string())
    }
}

/// A log reader's way into the open index, off the writer's thread: each piece of work it hands over is applied by the
/// writer a transaction at a time behind what the serving core writes, and the reader waits for the commit that completes
/// it (one read chunk of frames in memory at a time). The log is decoded here, never on the writer.
#[derive(Clone, Copy)]
pub(super) struct ToWriter<'a> {
    pub(super) sender: &'a mpsc::Sender<Command>,
    /// The session the work is of: whose debt it settles, and whose turn it takes.
    pub(super) session: &'a str,
    /// Set when a piece of work failed on a disk that takes no writes ([`DbError::Unwritable`]).
    pub(super) unwritable: Option<&'a std::cell::Cell<bool>>,
}

impl ToWriter<'_> {
    pub(super) fn send(&self, work: RepairWork) -> Result<(), String> {
        let (ack, done) = mpsc::channel();
        let stopped = || "the index writer stopped".to_owned();
        self.sender.send(Command::Repair { work, ack }).map_err(|_| stopped())?;
        done.recv().map_err(|_| stopped())?.map_err(|e| {
            if let Some(unwritable) = self.unwritable {
                unwritable.set(matches!(e, DbError::Unwritable(_)));
            }
            e.to_string()
        })
    }

    /// [`Self::replay`] of `frames` with the row `start` holds (taken), or nothing when there is neither.
    pub(super) fn replay_from(&self, folded: &str, start: &mut Option<CatalogHead>, frames: Vec<ProjectedFrame>) -> Result<(), String> {
        if frames.is_empty() && start.is_none() {
            return Ok(());
        }
        self.replay(folded, start.take(), frames)
    }

    /// `frames`, folded as `folded`; with `start`, the row written dirty before them.
    pub(super) fn replay(&self, folded: &str, start: Option<CatalogHead>, frames: Vec<ProjectedFrame>) -> Result<(), String> {
        self.send(RepairWork::Replay(Box::new(Replay {
            session: self.session.to_owned(),
            frames_session: folded.to_owned(),
            start,
            frames,
            next: 0,
            part: 0,
            finish: None,
            split: true,
            partial: false,
        })))
    }
}

impl ProjectTo for ToWriter<'_> {
    /// The row is there (it is marked dirty); it is written once the log is folded.
    fn started(&mut self, _head: &CatalogHead) -> Result<(), String> {
        Ok(())
    }

    fn frames(&mut self, session: &str, frames: Vec<ProjectedFrame>) -> Result<(), String> {
        if frames.is_empty() {
            return Ok(());
        }
        self.replay(session, None, frames)
    }
}

/// The way into the open index of a session replayed from its first frame: the head at its `session` frame goes with the
/// first frames, as the row written dirty before them.
pub(super) struct Streaming<'a> {
    pub(super) to: ToWriter<'a>,
    pub(super) start: Option<CatalogHead>,
}

impl ProjectTo for Streaming<'_> {
    fn started(&mut self, head: &CatalogHead) -> Result<(), String> {
        self.start = Some(head.clone());
        Ok(())
    }

    fn frames(&mut self, session: &str, frames: Vec<ProjectedFrame>) -> Result<(), String> {
        self.to.replay_from(session, &mut self.start, frames)
    }
}

/// The way into the open index of a session it holds no row of ([`SqliteStore::adopt`]): the row is written first, marked
/// dirty, as a rebuild writes it before the frames; then each message is applied by the writer thread while the caller waits.
pub(super) struct Adopting<'a> {
    pub(super) sender: &'a mpsc::Sender<Command>,
    /// The session is listed by a pending row ([`PENDING_LOG_ID`]), which holds no frame yet.
    pub(super) pending: bool,
}

impl Adopting<'_> {
    pub(super) fn ask(&self, make: impl FnOnce(Ack) -> Command) -> Result<(), String> {
        let stopped = || "the index writer stopped".to_owned();
        let (ack, done) = oneshot::channel();
        self.sender.send(make(ack)).map_err(|_| stopped())?;
        done.blocking_recv().map_err(|_| stopped())?.map_err(|e| e.to_string())
    }

    pub(super) fn row(&self, head: &CatalogHead, dirty: DirtyMark) -> Result<(), String> {
        self.ask(|ack| Command::Upsert { head: Arc::new(head.clone()), dirty, ack: Some(ack) })
    }

    /// The pending row becomes the row of the log that is there now: its identity, marked dirty until the folded row is
    /// written. What it lists stays as it was meanwhile.
    pub(super) fn arrived(&self, session: &str, log_id: &str, base_session: Option<&str>) -> Result<(), String> {
        let (session, log_id, base_session) = (session.to_owned(), log_id.to_owned(), base_session.map(str::to_owned));
        self.ask(|ack| Command::Arrived { session, log_id, base_session, ack })
    }
}

impl ProjectTo for Adopting<'_> {
    fn started(&mut self, head: &CatalogHead) -> Result<(), String> {
        if self.pending {
            return self.arrived(&head.session, &head.log_id, head.base_session.as_deref());
        }
        self.row(head, DirtyMark::Set)
    }

    fn frames(&mut self, session: &str, frames: Vec<ProjectedFrame>) -> Result<(), String> {
        if frames.is_empty() {
            return Ok(());
        }
        ToWriter { sender: self.sender, session, unwritable: None }.replay(session, None, frames)
    }
}

/// The way into the open index of a session a rebuild owes: what its log reads is held to go as one whole session
/// ([`Replay::finish`]); past [`APPEND_ROWS`] frames it spills, and goes on a read chunk at a time ([`Streaming`]).
pub(super) struct Collecting<'a> {
    pub(super) to: ToWriter<'a>,
    pub(super) start: Option<CatalogHead>,
    pub(super) session: String,
    pub(super) frames: Vec<ProjectedFrame>,
    pub(super) spilled: bool,
}

impl Collecting<'_> {
    /// What is held goes in a message, and nothing is held from here on.
    pub(super) fn spill(&mut self) -> Result<(), String> {
        if std::mem::replace(&mut self.spilled, true) {
            return Ok(());
        }
        let frames = std::mem::take(&mut self.frames);
        self.to.replay_from(&self.session, &mut self.start, frames)
    }
}

impl ProjectTo for Collecting<'_> {
    fn started(&mut self, head: &CatalogHead) -> Result<(), String> {
        self.start = Some(head.clone());
        Ok(())
    }

    fn frames(&mut self, session: &str, frames: Vec<ProjectedFrame>) -> Result<(), String> {
        if self.spilled {
            return self.to.replay_from(session, &mut self.start, frames);
        }
        session.clone_into(&mut self.session);
        self.frames.extend(frames);
        if self.frames.len() > APPEND_ROWS {
            return self.spill();
        }
        Ok(())
    }
}

/// The `log_id` of the row of a session the migration has still to convert: it has no log yet. The row is what the earlier
/// version listed for it, so the session is in the list from the first start; taking the session in replaces it.
pub const PENDING_LOG_ID: &str = "migration-pending";

impl SqliteStore {
    /// Lists the sessions the migration has still to convert, each by the row the earlier version kept of it: a head's
    /// `header` and its stats are that row's fields, and its `log_id` is [`PENDING_LOG_ID`]. A session the index holds a
    /// row of is left as it is. All of them are written in one transaction.
    pub async fn list_pending(&self, sessions: Vec<(CatalogHead, crate::summary::MessageStats)>) -> Result<(), DbError> {
        self.ask(|ack| Command::Pending { sessions, ack }).await
    }

    /// The sessions still listed by a pending row that have no log under `<data>/sessions`: listed, and not there. What
    /// its caller withdraws: the complete set, read once every session owed its rows is ready, or an error and nothing.
    #[allow(clippy::disallowed_methods, reason = "runs on the read lane job (lane proof argument)")]
    pub async fn pending_sessions(&self, data: &Path) -> Result<Vec<String>, DbError> {
        let sessions = data.join("sessions");
        Ok(self
            .shared
            .gate
            .read_exact_in_lane(Need::All, move |_, c| {
                let mut stmt = c.prepare_cached("SELECT id FROM sessions WHERE log_id = ?1 AND deleted = 0")?;
                let listed: Vec<String> = stmt.query_map([PENDING_LOG_ID], |r| r.get(0))?.collect::<Result<_, _>>()?;
                Ok(listed.into_iter().filter(|id| !sessions.join(id).join(crate::log::log_name(0)).is_file()).collect())
            })
            .await?)
    }

    /// Brings a session whose folder another writer published under `<data>/sessions` while the index is open (the
    /// migration, converting behind a serving core) into the index: its row, then every frame of its log, then the row again
    /// from the folded log, written clean. The row goes through the writer's own upsert, so the row sink is told of it as of
    /// any created session. A session the index already holds a row of is left as it is, unless the row is a pending one
    /// ([`PENDING_LOG_ID`]): that row stays as listed while the frames go in from the cursor it holds, and the folded row
    /// replaces it. A process that ends in between leaves the row to be taken in again, from its cursor.
    ///
    /// Blocks the calling thread on the log's reads and the writer's answers: it must be no runtime's thread.
    #[allow(clippy::disallowed_methods, reason = "blocking by contract: the caller is the migration's own thread")]
    pub fn adopt(&self, data: &Path, session: &str) -> Result<(), DbError> {
        let held: Option<String> =
            self.with_of(&[session], |c| Ok(c.prepare_cached("SELECT log_id FROM sessions WHERE id = ?1")?.query_row([session], |r| r.get(0)).optional()?))?;
        // A pending row holds no frame: the row takes the log's identity at its first frame, dirty from there on, so a process
        // that ends after it leaves a session the boot reconcile finishes (and this, on the next run, leaves alone).
        let pending = match held.as_deref() {
            None => false,
            Some(PENDING_LOG_ID) => true,
            Some(_) => return Ok(()),
        };
        let mut to = Adopting { sender: self.shared.gate.feed(&[session])?, pending };
        let dir = data.join("sessions").join(session);
        let mut fold = None;
        let damage = project_session(&mut to, &dir, &crate::blobs::BlobStore::new(data), &mut fold, None)
            .map_err(DbError::Write)?
            .err()
            .map(|(error, at)| damage_text(&dir, at, &error));
        let head = fold.as_ref().map_or_else(|| unreadable_head(session), CatalogHead::of);
        if pending && fold.is_none() {
            // A log with no readable first frame: the row is that of an unreadable session, which is never listed.
            to.arrived(session, &head.log_id, None).map_err(DbError::Write)?;
        }
        to.row(&head, DirtyMark::Clear).map_err(DbError::Write)?;
        if let Some(damage) = damage {
            let session = session.to_owned();
            to.ask(|ack| Command::Status { session, status: SessionStatus::Damaged, damage: Some(damage), ack }).map_err(DbError::Write)?;
        }
        Ok(())
    }
}

/// The log in `dir` replayed from its first frame, the rows the index held of the session purged first and its hole recorded
/// with the first of them: read here, applied by the writer a transaction at a time.
fn replay_whole_log(
    to: ToWriter<'_>,
    data: &Path,
    dir: &Path,
    blobs: &crate::blobs::BlobStore,
    fold: &mut Option<crate::fold::Fold>,
) -> Result<Result<(), LogFailure>, String> {
    to.send(RepairWork::Purge { session: to.session.to_owned(), started: false })?;
    #[cfg(test)]
    reconcile_seam::wait_in_rebuild(data);
    #[cfg(not(test))]
    let _ = data;
    project_session(&mut Streaming { to, start: None }, dir, blobs, fold, None)
}

/// A live session's rows brought up to its log ([`SqliteStore::catch_up`]): the frames past the index's cursor, or all of them
/// into rows purged first when some past it are in, then its row, its mark left as it is.
#[allow(clippy::disallowed_methods, reason = "blocking by contract: runs inside a read lane job")]
pub(super) fn catch_up(c: &Connection, sender: &mpsc::Sender<Command>, data: &Path, session: &str) -> Result<bool, DbError> {
    if withheld::is_withheld_in(c, session)? {
        return Ok(false);
    }
    let unwritable = std::cell::Cell::new(false);
    let failed = |why: String| if unwritable.get() { DbError::Unwritable(why) } else { DbError::Write(why) };
    let to = ToWriter { sender, session, unwritable: Some(&unwritable) };
    let (dir, blobs) = (data.join("sessions").join(session), crate::blobs::BlobStore::new(data));
    let holed = c.prepare_cached("SELECT 1 FROM meta WHERE key = ?1")?.exists([hole_key(session)])?;
    let mut fold = None;
    let read = if holed {
        replay_whole_log(to, data, &dir, &blobs, &mut fold)
    } else {
        let from = projected_on(c, session)?;
        let mut to = to;
        project_session(&mut to, &dir, &blobs, &mut fold, from)
    };
    // A log that does not read to its end is left to the next start, which records the damage.
    if let Err((error, at)) = read.map_err(failed)? {
        return Err(DbError::Write(damage_text(&dir, at, &error)));
    }
    let head = CatalogHead::of(fold.as_ref().ok_or_else(|| DbError::Write(format!("{session}: its log holds no frame")))?);
    let finish = Finish { session: session.to_owned(), head, damage: None, dirty: DirtyMark::Keep, recovery: true, replaced: holed, viewing: false };
    to.send(RepairWork::Finish(Box::new(finish))).map_err(failed)?;
    Ok(true)
}

/// The rows of a rewritten session rebuilt from its log ([`SqliteStore::reproject`]): its rows purged, its hole recorded
/// with the first of them, its log read here and replayed by the writer, then its row, with which the hole goes.
#[allow(clippy::disallowed_methods, reason = "blocking by contract: runs inside a read lane job")]
pub(super) fn replay_rewritten(sender: &mpsc::Sender<Command>, rewrite: &Rewritten) -> Result<(), String> {
    let Rewritten { data, session, dirty } = rewrite;
    let to = ToWriter { sender, session, unwritable: None };
    let dir = data.join("sessions").join(session);
    let mut fold = None;
    let damage = replay_whole_log(to, data, &dir, &crate::blobs::BlobStore::new(data), &mut fold)?.err().map(|(error, at)| damage_text(&dir, at, &error));
    let head = fold.as_ref().map_or_else(|| unreadable_head(session), CatalogHead::of);
    to.send(RepairWork::Finish(Box::new(Finish { session: session.clone(), head, damage, dirty: *dirty, recovery: false, replaced: true, viewing: false })))
}

/// The repairs a start owes (RL §9.2 rule 5), on their own thread: one session at a time, in the order the gate gives
/// them, each settled as it ends so the accesses that wait for it go on while the rest are repaired.
pub(super) fn repair_owed(repairer: &gate::Repairer, data: &Path) {
    let blobs = crate::blobs::BlobStore::new(data);
    while let Some((session, forced)) = repairer.next() {
        #[cfg(any(test, feature = "test-support"))]
        repair_hold::wait_if_held(data, &session);
        if repair_and_settle(repairer, data, &blobs, &session, forced).is_none() {
            // As a process ending there: nothing more is repaired, and what is pending stays so.
            repairer.end();
            return;
        }
    }
}

/// [`repair_session`], then its outcome settled. `None`: the test seam ended the process mid-repair; dropping the repairer
/// fails every access to what is pending.
pub(super) fn repair_and_settle(repairer: &gate::Repairer, data: &Path, blobs: &crate::blobs::BlobStore, session: &str, forced: bool) -> Option<()> {
    let outcome = match repair_session(repairer, data, blobs, session, forced) {
        Ok(Some(outcome)) => outcome,
        Ok(None) => return None,
        Err(why) => gate::Repaired::Failed(format!("{session}: {why}")),
    };
    #[cfg(test)]
    reconcile_seam::wait_before_settle(data, session);
    repairer.settle(session, outcome);
    Some(())
}

/// The repair of one session: its log projected from the index's cursor on, then its row, written clean; rebuilt from its
/// first frame when its rows hold frames past the cursor. A session of the withheld set is not projected (unless
/// `forced`: it is being released, its rewrite done). `Ok(None)`: the test seam ended it, as a process ending there.
#[allow(clippy::disallowed_methods, reason = "blocking by contract: runs on the repairs' own thread")]
pub(super) fn repair_session(
    repairer: &gate::Repairer,
    data: &Path,
    blobs: &crate::blobs::BlobStore,
    session: &str,
    forced: bool,
) -> Result<Option<gate::Repaired>, String> {
    let (pool, sender) = (&repairer.pool, &repairer.sender);
    if !forced && pool.with(|c| Ok(withheld::is_withheld_in(c, session)?)).map_err(|e| e.to_string())? {
        return Ok(Some(gate::Repaired::Left));
    }
    let dir = data.join("sessions").join(session);
    let meta_held = |key: String| pool.with(|c| Ok(c.prepare_cached("SELECT 1 FROM meta WHERE key = ?1")?.exists([key])?)).map_err(|e| e.to_string());
    let holed = meta_held(hole_key(session))?;
    let owed_rebuild = !holed && meta_held(rebuild_key(session))?;
    if !holed && !owed_rebuild && !dir.is_dir() {
        return Ok(Some(gate::Repaired::Done));
    }
    #[cfg(test)]
    if reconcile_seam::fails_here(data) || reconcile_seam::fails_session(data, session) {
        return Err("the test seam failed the index write".to_owned());
    }
    let to = ToWriter { sender, session, unwritable: None };
    if !dir.is_dir() {
        // A session owed its rows whose folder went meanwhile: nothing is left to rebuild them from.
        to.send(RepairWork::Forget { session: session.to_owned() })?;
        return Ok(Some(gate::Repaired::Done));
    }
    let mut fold = None;
    let mut collecting = None;
    let read = if holed {
        // Its rows hold frames past its cursor, or a rebuild of them was cut off (its row is then gone, or dirty with
        // part of its frames in): they are not continued from the cursor. They go, the hole kept, and the log is replayed
        // from its first frame, read here and applied by the writer a transaction at a time.
        replay_whole_log(to, data, &dir, blobs, &mut fold)?
    } else if owed_rebuild {
        // No row yet: the log is read whole for one transaction shared with the other repairs', or past its size the row
        // is written dirty at the log's first frame and the frames follow.
        let collected = collecting.insert(Collecting { to, start: None, session: session.to_owned(), frames: Vec::new(), spilled: false });
        project_session(collected, &dir, blobs, &mut fold, None)?
    } else {
        let from = pool.with(|c| projected_on(c, session)).map_err(|e| e.to_string())?;
        let mut to = to;
        project_session(&mut to, &dir, blobs, &mut fold, from)?
    };
    let damage = read.err().map(|(error, at)| damage_text(&dir, at, &error));
    #[cfg(test)]
    if reconcile_seam::ends_here(data) {
        return Ok(None);
    }
    let head = fold.as_ref().map_or_else(|| unreadable_head(session), CatalogHead::of);
    let finish = |head, damage| Finish { session: session.to_owned(), head, damage, dirty: DirtyMark::Clear, recovery: true, replaced: holed, viewing: false };
    if let Some(mut collected) = collecting {
        // A fork's row waits for its base's view: it goes the way below, which computes the view once the base is in.
        if !collected.spilled && head.base_session.is_none() {
            to.send(RepairWork::Replay(Box::new(Replay {
                session: session.to_owned(),
                frames_session: std::mem::take(&mut collected.session),
                start: collected.start.take(),
                frames: std::mem::take(&mut collected.frames),
                next: 0,
                part: 0,
                finish: Some(finish(head, damage)),
                split: false,
                partial: false,
            })))?;
            return Ok(Some(gate::Repaired::Done));
        }
        collected.spill()?;
    }
    // A fork is not ready before the base it reads: a base owed a repair too (a rebuild owes every session) is repaired
    // first, by this thread when no other holds it. A base that failed fails the fork, and one held for its rewrite holds
    // the fork until it is released.
    if let Some(base) = head.base_session.as_deref() {
        loop {
            match repairer.take_or_wait(base, session) {
                gate::Base::Take(forced) => {
                    if repair_and_settle(repairer, data, blobs, base, forced).is_none() {
                        return Ok(None);
                    }
                }
                gate::Base::Ready => break,
                gate::Base::Held => return Ok(Some(gate::Repaired::LeftFor(base.to_owned()))),
                gate::Base::Failed(why) => return Err(format!("its base {base} was not recovered ({why})")),
                gate::Base::Stopped => return Err("the index writer stopped".to_owned()),
            }
        }
    }
    to.send(RepairWork::Finish(Box::new(finish(head, damage))))?;
    Ok(Some(gate::Repaired::Done))
}

pub(super) fn fold_owned(record: &crate::schema::record::Record) -> bool {
    use crate::schema::record::Record;
    matches!(record, Record::Session(_) | Record::Checkpoint(_) | Record::Meta(_))
}

/// What a record projects to: a record whose body is lost keeps its references and op and no rows of its own; an unreadable
/// body that is no loss (an I/O error that may pass) fails the read.
pub(super) fn project_record(
    record: &crate::schema::record::Record,
    ordinal: u64,
    resolve: &mut crate::fold::ResolveBody<'_>,
    gone: &std::cell::RefCell<Vec<crate::schema::bounded::Digest>>,
    losses: &mut crate::fold::Losses,
) -> Result<(FrameKind, Option<crate::projection::ProjectedOp>, Option<crate::projection::Receipt>), String> {
    let mut lost = |e: String| -> Result<(), String> {
        let digests = crate::fold::take_lost(gone).ok_or(e)?;
        if !fold_owned(record) {
            losses.row(ordinal, digests);
        }
        Ok(())
    };
    let (kind, op) = match crate::projection::project(record, resolve) {
        Ok(projected) => projected,
        Err(e) => {
            lost(e)?;
            (FrameKind::Other, crate::projection::record_op(record))
        }
    };
    let receipt = match crate::projection::receipt(record, resolve) {
        Ok(receipt) => receipt,
        Err(e) => {
            lost(e)?;
            None
        }
    };
    for blob in crate::projection::unread_bodies(record) {
        if let Err(e) = resolve(blob) {
            losses.row(ordinal, crate::fold::take_lost(gone).ok_or(e)?);
        }
    }
    Ok((kind, op, receipt))
}

/// Projects the log in `dir` forward into `to`, folding into `fold`. The outer error is
/// an index write failure; the inner one is the log's own failure, after which the frames
/// before it stay projected. `from`: the index already holds every frame before this one
/// (the reconcile), so those are folded only.
pub(super) fn project_session(
    to: &mut impl ProjectTo,
    dir: &Path,
    blobs: &crate::blobs::BlobStore,
    fold: &mut Option<crate::fold::Fold>,
    from: Option<FramePos>,
) -> Result<Result<(), LogFailure>, String> {
    use crate::log::ForwardEnd;
    let log = |e: String| (e, None);
    // The end of the read: the log's own failure with the losses.
    let finish = |losses: &crate::fold::Losses, failure: Option<LogFailure>| -> Result<Result<(), LogFailure>, String> {
        Ok(match failure {
            None if losses.is_empty() => Ok(()),
            None => Err((losses.describe(), None)),
            Some((error, at)) if losses.is_empty() => Err((error, at)),
            Some((error, at)) => Err((format!("{error}; {}", losses.describe()), at)),
        })
    };
    let first = match crate::log::first_ordinal_unlaned(dir) {
        Ok(first) => first,
        Err(e) => return finish(&crate::fold::Losses::default(), Some(log(e.to_string()))),
    };
    let start = FramePos { ordinal: first, file_no: 0, offset: 0 };
    let mut pos = start;
    let mut from = from;
    // A body whose blob is missing or corrupt stops nothing (FORMAT.md §4.5): its record is folded and projected as far
    // as it can be, every later frame is projected with its references, and the losses become the session's damage.
    let gone = std::cell::RefCell::new(Vec::new());
    let mut resolve = crate::fold::noting(blobs, &gone);
    let mut losses = crate::fold::Losses::default();
    // The fold was restored from an anchor: it holds no row from before it, so a record that reaches behind the anchor (a
    // rewind across it) cannot be folded from there. Such a record is no damage: the log is folded again from its first frame.
    let mut anchored = false;
    if let Some(from) = from
        && fold.is_none()
        && let Some((anchor, restored, next)) = crate::log::anchor_fold_before_unlaned(dir, from, &mut resolve)
        && anchor.ordinal < from.ordinal
    {
        *fold = Some(restored);
        pos = next;
        anchored = true;
    }
    // An anchor that did not read is no loss: the fold starts at the `session` frame instead.
    crate::fold::take_lost(&gone);
    loop {
        let read = match crate::log::read_forward_unlaned(dir, pos, APPEND_BYTES as u64) {
            Ok(read) => read,
            Err(e) => return finish(&losses, Some(log(e.to_string()))),
        };
        let mut frames = Vec::with_capacity(read.frames.len());
        let mut failure = None;
        let mut refold = None;
        for (record, at, frame_len) in &read.frames {
            let folded = crate::fold::fold_salvaging(fold, record, *at, &mut resolve, &gone, &mut losses);
            let started = match folded {
                Ok(started) => started,
                Err(_) if std::mem::take(&mut anchored) => {
                    refold = Some(*at);
                    break;
                }
                Err(e) => {
                    failure = Some(log(e));
                    break;
                }
            };
            let f = fold.as_ref().expect("folded");
            if started && from.is_none() {
                to.started(&CatalogHead::of(f))?;
            }
            if from.is_some_and(|from| at.ordinal < from.ordinal) {
                continue;
            }
            let (kind, op, receipt) = match project_record(record, at.ordinal, &mut resolve, &gone, &mut losses) {
                Ok(projected) => projected,
                Err(e) => {
                    failure = Some(log(e));
                    break;
                }
            };
            frames.push(ProjectedFrame {
                pos: *at,
                frame_len: *frame_len,
                kind,
                op,
                receipt,
                history_rev: f.history_rev,
                rows: f.rows,
                visible_rows: f.visible_rows,
            });
        }
        let folded_session = fold.as_ref().map(|f| f.session.clone()).unwrap_or_default();
        to.frames(&folded_session, frames)?;
        if let Some(at) = refold {
            // From the first frame, what the index holds is folded only: every frame before the cursor the read started
            // with, and those this pass projected up to `at`. So the boundary is the later of the two: a failure in the
            // part before the cursor (folded only, between the anchor and it) projects nothing a second time.
            crate::fold::take_lost(&gone);
            *fold = None;
            from = from.filter(|from| from.ordinal >= at.ordinal).or(Some(at));
            pos = start;
            continue;
        }
        if let Some(failure) = failure {
            return finish(&losses, Some(failure));
        }
        match read.next {
            ForwardEnd::More(next) => pos = next,
            ForwardEnd::Done { .. } if fold.is_some() => return finish(&losses, None),
            ForwardEnd::Done { .. } => return finish(&losses, Some(log("the log holds no frame".into()))),
            ForwardEnd::Damaged(d) => return finish(&losses, Some(("a frame fails its check".into(), Some(d)))),
        }
    }
}

/// `sessions.damage` (FORMAT.md §3.4): the log file, the error, and the damaged frame
/// when the reader names it.
pub(super) fn damage_text(dir: &Path, at: Option<crate::log::Damage>, error: &str) -> String {
    let file_no = at.as_ref().map_or(0, |d| d.file_no);
    let mut damage = serde_json::json!({
        "path": dir.join(crate::log::log_name(file_no)).to_string_lossy(),
        "error": error,
    });
    if let Some(d) = at {
        damage["file_no"] = d.file_no.into();
        damage["offset"] = d.offset.into();
        damage["ordinal"] = d.ordinal.into();
    }
    damage.to_string()
}

/// The row of a session whose log has no readable `session` frame: no header, no
/// `log_id`, so it is never listed, searched or summarized; only its damage is kept.
pub(super) fn unreadable_head(id: &str) -> CatalogHead {
    let mut header = crate::schema::shared_header::SharedHeader::new();
    header.insert("id".into(), id.into());
    CatalogHead { session: id.to_owned(), log_id: String::new(), base_session: None, header }
}

pub(super) use mixdog_rt::time::now_ms_f64 as now_ms;

/// `frames` into a connection no serving core writes through (the migration's projector, a store before it serves), each
/// transaction one step of [`apply_frames`]. The serving writer applies one such step a dispatch ([`Writer::replay_part`]),
/// and looks at its queue between two.
pub(super) fn apply_all(conn: &mut Connection, session: &str, frames: &[ProjectedFrame]) -> rusqlite::Result<()> {
    let (mut next, mut part) = (0, 0);
    loop {
        let tx = conn.transaction()?;
        let done = apply_frames(&tx, session, frames, &mut next, &mut part, &mut Budget::new(APPEND_ROWS))?;
        tx.commit()?;
        if done {
            return Ok(());
        }
    }
}
