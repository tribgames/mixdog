use mixdog_core_api::work_provenance::Holding;
use mixdog_core_api::work_provenance::WorkKind;
use mixdog_core_api::work_provenance::WorkProvenance;

use super::*;

impl SessionActor {
    /// The work with a live lease that holds this session's loop.
    pub(super) fn loop_work(&self) -> Vec<Holding> {
        let leased = self.provenance().map(|provenance| provenance.holding(self.id.as_str())).unwrap_or_default();
        let all = super::super::turn_loop::waits_for_commands(&self.projected.header);
        leased.into_iter().filter(|held| all || held.holds_loops()).collect()
    }

    /// What holds the open loop while no turn runs ([`super::super::turn_loop`]): the work of this session's that holds it, and the
    /// queue entries that run with no new decision.
    pub(super) fn loop_holds(&self) -> super::super::turn_loop::Holds {
        let work = self.loop_work();
        let wake = std::cell::OnceCell::new();
        let owed = self.projected.queue.iter().filter(|q| self.owed_a_turn(q, &wake)).map(|q| q.qid.clone()).collect();
        let queued = self.queue_holds.values().flatten().map(|hold| hold.task_id().to_owned()).collect();
        super::super::turn_loop::Holds { work, owed, queued }
    }

    /// The queue keeps a hold while its entry runs unasked: one whose entry left the queue (a turn took it, it was removed) or
    /// now waits for a decision lets go.
    pub(super) fn keep_queue_holds(&mut self) {
        if self.queue_holds.is_empty() {
            return;
        }
        let wake = std::cell::OnceCell::new();
        let owed: std::collections::HashSet<String> = self.projected.queue.iter().filter(|q| self.owed_a_turn(q, &wake)).map(|q| q.qid.clone()).collect();
        let gone: Vec<String> = self.queue_holds.keys().filter(|qid| !owed.contains(*qid)).cloned().collect();
        let released: Vec<_> = gone.iter().filter_map(|qid| self.queue_holds.remove(qid)).collect();
        drop(released);
    }

    /// The turn under way holds the loops of the sends it took from the queue as the entries `qids` until it ends, also of those
    /// that waited for a decision and had let go of them.
    pub(super) fn hold_taken_sends(&mut self, qids: &[String]) {
        let Some(provenance) = self.provenance().filter(|_| !qids.is_empty()) else { return };
        let Some(run) = self.run.as_mut() else { return };
        let me = self.id.as_str();
        let holds =
            provenance.hold_sends(&|send| send.worker_session_id.as_deref() == Some(me) && send.queued_id.as_ref().is_some_and(|qid| qids.contains(qid)));
        for hold in holds {
            if let Some(qid) = provenance.get(hold.task_id()).and_then(|send| send.queued_id) {
                run.sends.push((qid, hold));
            }
        }
    }

    /// `left` (id, submission) were in the stored queue before the record just stored took entries out of it: the loops that waited
    /// on those no turn runs let go. Whoever watches a follow-up is told its submission: its record may name no entry yet.
    pub(super) fn let_go_of_unrun(&mut self, left: Vec<(String, String)>) {
        let kept = |qid: &String| {
            self.acked.queue.iter().chain(self.projected.queue.iter()).any(|q| q.qid == *qid)
                || self.run.as_ref().is_some_and(|run| run.work.qids.contains(qid))
        };
        let (unrun, submissions): (Vec<String>, Vec<String>) = left.into_iter().filter(|(qid, _)| !kept(qid)).unzip();
        if unrun.is_empty() {
            return;
        }
        let released: Vec<_> = unrun.iter().filter_map(|qid| self.queue_holds.remove(qid)).collect();
        drop(released);
        for listener in self.cell.turn_listeners() {
            listener.follow_ups_dropped(&submissions);
        }
    }

    /// What an earlier runtime left holding this thread's loop goes on holding it only when the loop the header kept waited on
    /// it (a send it queued on a worker): no later loop of this thread is that work's. A command's lease is the restart
    /// reconcile's, and a background tool call's is [`SessionDirectory::tell_cut_calls`](super::super::SessionDirectory::tell_cut_calls)'s,
    /// not this thread's to drop. As a worker, the sends queued on it before the restart are its queue's to hold while
    /// their entries run unasked; one its queue no longer holds was taken or dropped before that runtime died.
    ///
    /// Known limits, accepted as the loop is a display fact a restart may close early: a queued send whose record names no
    /// queue id (`enqueue_turn` returned none) is let go of here, and a descendant's report queued before the restart held
    /// its loops by a lease in memory only, so nothing holds them until that report's turn starts.
    pub(super) fn adopt_earlier_work(&mut self) {
        // What the queue held when this thread last unloaded in this process: its entries are still owed.
        if let Some(directory) = self.ch.directory.upgrade() {
            for (qid, holds) in directory.take_queue_holds(&self.id) {
                self.queue_holds.entry(qid).or_default().extend(holds);
            }
        }
        let Some(provenance) = self.provenance() else { return };
        let kept: std::collections::HashSet<String> = self.turn_loop.as_ref().map(|open| open.work.iter().cloned().collect()).unwrap_or_default();
        let earlier = provenance.holding(self.id.as_str()).into_iter().map(|held| held.work);
        let earlier = earlier.filter(|work| work.kind != WorkKind::ShellJob && !work.ends_with_core() && !work.is_generation());
        let stale: std::collections::HashSet<String> = earlier.map(|work| work.task_id).filter(|task| !kept.contains(task)).collect();
        drop(provenance.adopt(&|record| stale.contains(&record.task_id)));
        let me = self.id.as_str().to_owned();
        let queued = provenance.adopt(&|record| record.operation.as_deref() == Some("queued-send") && record.worker_session_id.as_deref() == Some(&me));
        for lease in queued {
            let qid = provenance.get(lease.task_id()).and_then(|record| record.queued_id);
            if let Some(qid) = qid.filter(|qid| self.projected.queue.iter().any(|q| q.qid == *qid)) {
                self.queue_holds.entry(qid).or_default().push(lease);
            }
        }
        self.check_earlier_sends(&*provenance);
        self.loop_check = true;
    }

    /// This loop waits on sends an earlier runtime queued on workers. A worker that loads answers for its own
    /// ([`Self::adopt_earlier_work`]), but nothing loads one that is done: its stored queue is read beside this load
    /// ([`JobDone::WorkerQueueRead`]).
    fn check_earlier_sends(&self, provenance: &dyn WorkProvenance) {
        let Some(directory) = self.ch.directory.upgrade() else { return };
        let earlier = provenance.holding(self.id.as_str()).into_iter().map(|held| held.work);
        let workers: std::collections::HashSet<String> = earlier
            .filter(|work| work.operation.as_deref() == Some("queued-send") && work.runtime_id != provenance.runtime_id())
            .filter_map(|work| work.worker_session_id)
            .collect();
        for worker in workers.into_iter().map(ThreadId::from).filter(|worker| directory.while_vacant(worker, || ()).is_some()) {
            let (store, thread, jobs) = (self.deps.store.clone(), worker.clone(), self.jobs_tx.clone());
            mixdog_core_base::support::lane_job(
                self.deps.lanes.io,
                "earlier-sends",
                // Never cancelled: an actor that ended takes no answer, and the read changes nothing.
                &CancellationToken::new(),
                move |lane| store.queued_ids(lane, &thread),
                move |queue| {
                    let _ = jobs.send(JobDone::WorkerQueueRead { worker, queue: queue.and_then(|queue| queue) });
                },
            );
        }
    }

    /// The sends of earlier runtimes that the stored queue of `worker` no longer holds died with those runtimes. A queue that could
    /// not be read leaves its sends holding until this thread loads again.
    pub(super) fn worker_queue_read(&self, worker: &ThreadId, queue: Result<Vec<String>, CoreError>) {
        let queue = match queue {
            Ok(queue) => queue,
            Err(CoreError::ThreadNotFound { .. }) => Vec::new(),
            Err(error) => {
                tracing::debug!(thread = %worker, "the queue of an earlier send's worker was not read: {error:?}");
                return;
            }
        };
        if let Some(directory) = self.ch.directory.upgrade() {
            directory.let_go_of_gone_sends(worker, &queue);
        }
    }

    /// The open loop as the header keeps it and the runtime section shows it (`holds`), or none of it once it closed.
    pub(super) fn write_loop(&mut self, holds: Option<&super::super::turn_loop::Holds>) {
        let (meta, shown) = self.loop_writes(holds);
        if let Some(meta) = meta {
            self.accept_record(meta, Class::Control, Display::None, Vec::new(), Vec::new());
        }
        if let Some(shown) = shown {
            self.accept_view(shown, Vec::new());
        }
    }

    /// [`Self::write_loop`]'s header record and runtime section change, each when it changes something.
    fn loop_writes(&self, holds: Option<&super::super::turn_loop::Holds>) -> (Option<Record>, Option<Change>) {
        let meta = super::super::turn_loop::header_change(&self.projected.header, self.turn_loop.as_ref())
            .map(|change| Record::Meta(MetaRecord { op: None, change: Slot::Inline(change) }));
        let shown = self.turn_loop.as_ref().zip(holds).map(|(open, holds)| {
            let directory = self.ch.directory.upgrade();
            let stage = |worker: &str| directory.as_ref()?.loaded_handle(&ThreadId::from(worker))?.cell.progress.borrow().stage();
            super::super::turn_loop::shown(open, holds, stage)
        });
        let changed = self.projected.sections.runtime.as_ref().and_then(|runtime| runtime.turn_loop.as_ref()) != shown.as_ref();
        (meta, changed.then(|| Change::Section(Section::TurnLoop(shown))))
    }

    /// The rule every change that removes turns from the history follows for the turn loop ([`super::super::turn_loop`]): a loop lives as
    /// long as the turn that opened it is in the stored history. A clear, a rewind, an undo's cut, a run's own prompt rewound and a
    /// Stop's hand-back each call this inside the unit that writes the removal, after its records, with the turns it removes:
    /// - a loop a surviving turn opened goes on, whichever of its turns leave;
    /// - a loop one of them opened leaves with them, unsettled: the header lets go of it in the removal's unit, and no row closes
    ///   it. Until that unit's write settles the loop waits aside, told of the work it waited on: stored, it is gone; withdrawn,
    ///   it is back as it was and settles as its work did meanwhile ([`Self::removal_withdrawn`]). No turn starts while it waits
    ///   ([`Self::starts_gated`]): whether that turn joins this loop or opens its own depends on how the write settles;
    /// - a closing on its way left the header still keeping the loop should it fail: when a removed turn opened that loop, the
    ///   header lets go of it in the removal's unit too.
    pub(in crate::session) fn remove_turns_loop(&mut self, removed: &dyn Fn(&str) -> bool) {
        let takes = self.turn_loop.as_ref().is_some_and(|open| removed(&open.turn));
        let kept = match super::super::turn_loop::stored(&self.projected.header) {
            Some(open) => removed(&open.turn),
            None => super::super::turn_loop::stored(&self.acked.header).is_some_and(|open| removed(&open.turn)),
        };
        if !takes && !kept {
            return;
        }
        let taken = if takes { self.turn_loop.take().map(|open| (open, self.loop_closing.take())) } else { None };
        let unset = HeaderChange { unset: vec![super::super::turn_loop::HEADER_KEY.into()], ..HeaderChange::default() };
        let entry =
            self.accept_record_entry(Record::Meta(MetaRecord { op: None, change: Slot::Inline(unset) }), Class::Control, Display::None, Vec::new(), Vec::new());
        if let (_, Some(shown)) = self.loop_writes(None) {
            self.accept_view(shown, Vec::new());
        }
        if let Some((open, closing)) = taken {
            self.loop_removed = Some(RemovedLoop { open, closing, entry });
        }
    }

    /// A loop a history change took waits for that change's write ([`Self::remove_turns_loop`]).
    pub(super) fn loop_removal_pending(&self) -> bool {
        self.loop_removed.as_ref().is_some_and(|removed| self.outbox.contains(removed.entry))
    }

    /// The entry `entry` failed: when it is the header record of the history change that took a loop, that change was withdrawn,
    /// and the loop is back as it was, to settle if its work ended meanwhile. True then.
    pub(in crate::session) fn removal_withdrawn(&mut self, entry: u64) -> bool {
        let Some(removed) = self.loop_removed.take_if(|removed| removed.entry == entry) else { return false };
        self.turn_loop = Some(removed.open);
        self.loop_closing = removed.closing;
        self.loop_check = true;
        true
    }

    /// A withdrawn write that let go of the loop the header keeps ([`Self::loop_withdrawn`]) let go of nothing: the loop goes on as
    /// the header keeps it, to close as its work ends. Called once the state is rebuilt without it.
    pub(super) fn loop_as_stored(&mut self) {
        if std::mem::take(&mut self.loop_withdrawn) && self.turn_loop.is_none() && self.loop_closing.is_none() {
            self.turn_loop = super::super::turn_loop::kept(&self.projected.header, self.projected.window.iter().map(|row| row.item.as_ref()));
        }
    }

    /// A turn starting at `at` joins the open loop, or opens one: answers the loop's start. The caller shows the loop once the turn
    /// runs ([`Self::write_loop`]).
    pub(super) fn join_loop(&mut self, turn: &TurnId, at: i64) -> i64 {
        // A closing owed is of a loop this turn now holds, or of none still open: the loop's own close owes it again.
        self.loop_closing = None;
        if let Some(open) = &self.turn_loop {
            return open.started_at;
        }
        self.turn_loop = Some(super::super::turn_loop::OpenLoop::opened(turn.as_str(), at));
        at
    }

    /// The open loop closes when nothing holds it now (the caller knows no turn runs), as of the latest of its turns' ends and
    /// the ends of the work it waited on: answers the loop it closed, settled then, and the caller lets the header go of it with
    /// the row that closes it. Else it keeps what holds it.
    fn settle_loop(&mut self) -> Option<super::super::turn_loop::OpenLoop> {
        self.keep_queue_holds();
        let holds = self.loop_holds();
        let held = holds.work_ids();
        let provenance = self.provenance();
        let commands = super::super::turn_loop::waits_for_commands(&self.projected.header);
        let open = self.turn_loop.as_mut()?;
        // Work it waited on when it was last written that holds it no more let go meanwhile, whether or not this thread was told
        // (a reload, a release while it loaded). A header of a version whose loops every command held may name one nobody waits
        // for: its end dates no loop.
        let released: Vec<i64> = open
            .work
            .iter()
            .filter(|task| !held.contains(task))
            .filter_map(|task| {
                let provenance = provenance.as_ref()?;
                provenance.get(task).filter(|work| commands || work.may_hold_loops())?;
                provenance.released_at(task)
            })
            .map(|at| i64::try_from(at).unwrap_or(i64::MAX))
            .collect();
        for at in released {
            open.ended(at);
        }
        if holds.is_empty() {
            return self.turn_loop.take();
        }
        open.work = held;
        self.write_loop(Some(&holds));
        None
    }

    /// The turn `turn` of the open loop ended at `at`: answers how the end leaves the loop. A loop it closes is owed its closing
    /// row until the end carries it ([`Self::loop_closing`]).
    pub(in crate::session) fn close_loop(&mut self, turn: &TurnId, at: i64) -> super::super::turn_loop::LoopEnd {
        let Some(open) = self.turn_loop.as_mut() else {
            // A turn whose own prompt a change removed took its loop aside: that loop ends no earlier than the turn, should the
            // change be withdrawn.
            if let Some(removed) = self.loop_removed.as_mut() {
                removed.open.ended(at);
            }
            return super::super::turn_loop::LoopEnd { started_at: at, settled_at: Some(at) };
        };
        open.ended(at);
        let (started_at, opener) = (open.started_at, open.turn == turn.as_str());
        let closed = self.settle_loop();
        let settled_at = closed.as_ref().map(|closed| closed.settled_at);
        self.loop_closing = closed.map(|closed| super::super::turn_loop::Closing::of(closed, opener));
        super::super::turn_loop::LoopEnd { started_at, settled_at }
    }

    /// `row` is the end of a turn that `end` leaves its loop by: it carries the loop's start, and its settlement and opener when it
    /// closed it.
    pub(in crate::session) fn stamp_end(&mut self, row: &mut serde_json::Map<String, Value>, end: super::super::turn_loop::LoopEnd) {
        super::super::turn_loop::stamp(row, end);
        if end.settled_at.is_some()
            && let Some(closing) = self.loop_closing.take()
        {
            row.insert(super::super::turn_loop::LOOP_TURN.into(), json!(closing.turn));
        }
    }

    /// The loop a turn's end closed when that end stored no row (a refused start, a no-op turn, a prompt handed back): a row of
    /// its own says it settled, unless that turn was the whole loop and showed nothing; the header lets go of the loop with it.
    pub(in crate::session) fn show_loop_closing(&mut self) {
        if self.loop_closing.is_some() {
            self.outbox.begin_unit(false);
            self.write_loop_closing();
            self.outbox.end_unit();
        }
    }

    /// [`Self::show_loop_closing`]'s records, in the unit the caller writes.
    pub(in crate::session) fn write_loop_closing(&mut self) {
        if let Some(closing) = self.loop_closing.take() {
            if !closing.opener {
                self.show_loop_done(&closing);
            }
            self.write_loop(None);
        }
    }

    /// The header still keeps a loop whose closing row is stored (the store kept the row of a batch a kill cut, not the header's
    /// letting go of the loop written after it): the header lets go of it now, and no second closing is owed.
    pub(super) fn let_go_of_closed_loop(&mut self) {
        if self.turn_loop.is_none() && super::super::turn_loop::stored(&self.acked.header).is_some() {
            self.write_loop(None);
        }
    }

    /// The owed closing of the open loop, in a unit of its own shown only once stored: a failed save withdraws it whole, and the
    /// loop stays open as the header keeps it ([`JobDone::LoopClosingFailed`]).
    pub(in crate::session) fn write_closing_stored(&mut self) {
        let Some(closing) = self.loop_closing.take() else { return };
        let (ack, stored) = oneshot::channel();
        let first = self.outbox.next_id();
        // The header record of the closing is no event that may let go of the loop: a failed closing waits for one.
        let check = self.loop_check;
        self.outbox.begin_unit(false);
        let unattached = if closing.opener {
            Some(Effect::MarkAck(ack))
        } else {
            let id = new_id();
            self.show_stored_then(None, &id, super::super::turn_loop::done_row(&id, &closing), vec![Effect::MarkAck(ack)])
                .err()
                .and_then(|mut effects| effects.pop())
        };
        self.write_loop(None);
        self.outbox.end_unit();
        self.loop_check = check;
        if let Some(effect) = unattached {
            let Some(entry) = self.outbox.last_durable_mut(first) else { return };
            entry.effects.push(effect);
        }
        let jobs = self.jobs_tx.clone();
        tokio::spawn(async move {
            if !matches!(stored.await, Ok(Ok(()))) {
                let _ = jobs.send(JobDone::LoopClosingFailed(closing));
            }
        });
    }

    /// The end of a turn that `end` leaves its loop by is stored in the unit the caller writes: an end that closed the loop takes
    /// the header's record of it along.
    pub(in crate::session) fn end_stored(&mut self, end: super::super::turn_loop::LoopEnd) {
        if end.settled_at.is_some() {
            self.write_loop(None);
        }
    }

    fn show_loop_done(&mut self, closing: &super::super::turn_loop::Closing) {
        let id = new_id();
        let _ = self.show_stored(None, &id, super::super::turn_loop::done_row(&id, closing));
    }

    /// Once something that may let go of the open loop happened and no turn holds the session, the loop closes if nothing else
    /// holds it, with the row that says so and the header's letting go of it in one unit. True when it wrote something.
    pub(super) fn settle_idle_loop(&mut self) -> bool {
        if !self.loop_check || self.recovering || self.turn_busy() {
            return false;
        }
        self.loop_check = false;
        self.keep_queue_holds();
        if self.turn_loop.is_none() {
            return false;
        }
        let before = self.outbox.next_id();
        if let Some(closed) = self.settle_loop() {
            // The closing a failed one owed keeps whether its opener's end showed none (a run given up).
            let opener = self.loop_closing.as_ref().is_some_and(|owed| owed.opener);
            self.loop_closing = Some(super::super::turn_loop::Closing::of(closed, opener));
            self.write_closing_stored();
        }
        self.outbox.next_id() != before
    }
}
