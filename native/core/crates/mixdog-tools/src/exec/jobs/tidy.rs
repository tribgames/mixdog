//! The upkeep of the folder of command logs: one pass that learns whose each kept job is, removes what has aged and finds the
//! background jobs a gone runtime left running; and the removal of a deleted conversation's jobs.

use std::time::SystemTime;

use super::super::log_index::Known;
use super::registry::ProcessStarts;
use super::registry::RETENTION_MS;
use super::*;

/// Whether a process exists.
pub(super) type Alive = Arc<dyn Fn(u32) -> bool + Send + Sync>;

/// How many records one lane job of a pass reads: other maintenance work gets its turn in between.
const CHUNK: usize = 256;

impl ExecRuntime {
    /// The folder gets a pass on the first command and then once a day, on a runtime of any age.
    pub(super) fn ensure_log_pass(&self) {
        if !self.log_index.take_due(self.now_ms()) {
            return;
        }
        let weak = self.weak.clone();
        let pass = mixdog_rt::spawn("shell-log-sweep", TaskClass::Work, async move {
            if let Some(runtime) = weak.upgrade() {
                runtime.command_pass().await;
            }
        });
        *lock(&self.log_pass) = Some(pass);
    }

    /// The pass a command asked for. What the first one finds left running waits for the start's reconcile, which holds the loops
    /// of their owners; a later one ends them itself.
    async fn command_pass(&self) {
        let one = self.log_gate.lock().await;
        // The start's own came first.
        if !self.log_index.awaits_pass() {
            return;
        }
        let (mut lost, whole) = self.tidy_logs().await;
        let Some(alive) = self.alive.get().filter(|_| self.is_reconciled()) else {
            *lock(&self.unsettled) = Some((lost, whole));
            return;
        };
        drop(one);
        // One this process wrote and holds no more has ended here.
        lost.retain(|kept| kept.writer() != std::process::id());
        self.settle_lost(HashMap::new(), lost, whole, alive).await;
    }

    /// What the passes learned once they got to `wanted`, or [`Known::Nothing`] on `cancel`.
    pub(super) async fn logs_known(&self, wanted: Known, cancel: &CancellationToken) -> Known {
        self.ensure_log_pass();
        self.log_index.reached(wanted, cancel).await
    }

    /// Shutdown: a pass that runs ends, and the next runtime takes up what it left.
    pub(super) async fn end_log_pass(&self) {
        self.log_stop.cancel();
        let pass = lock(&self.log_pass).take();
        if let Some(pass) = pass {
            let _ = pass.await;
        }
        drop(self.log_gate.lock().await);
    }

    fn holds_job(&self, id: &str) -> bool {
        lock(&self.jobs).contains_key(id)
    }

    /// One pass over the folder, `log_gate` held, the newest records first: every record not read before is read into the index,
    /// and a job whose files have all aged goes with them. The background jobs whose record says a runtime that is gone left them
    /// running, and whether every record was read.
    ///
    /// Of the aged ones only those stay whose command may still run: a background one is ended by the start's reconcile first;
    /// a foreground one cut off by its runtime's end has nobody left to end it, so it goes once its process is gone.
    pub(super) async fn tidy_logs(&self) -> (Vec<KeptJob>, bool) {
        let (lane, dir, stop) = (self.config.lanes.maintenance, &self.config.spill_dir, &self.log_stop);
        let (known, open) = self.log_index.begin(self.now_ms());
        let Some(mut listed) = spill::list_jobs(lane, stop, dir).await else {
            self.log_index.end(false, &HashSet::new());
            return (Vec::new(), false);
        };
        let gone: HashSet<String> = {
            let there: HashSet<&str> = listed.jobs.iter().map(|job| job.id.as_str()).collect();
            known.iter().filter(|id| !there.contains(id.as_str()) && !self.holds_job(id)).cloned().collect()
        };
        // Deleted by a core that ended before it came to all of their jobs; this one may know some already.
        let mut removed = true;
        for owner in &listed.purged {
            removed &= self.purge_known(&ThreadId::from(owner.as_str())).await;
        }
        listed.jobs.retain(|job| job.aged || open.contains(&job.id) || !known.contains(&job.id));
        listed.jobs.sort_unstable_by_key(|job| std::cmp::Reverse(job.at));
        self.log_index.expect(listed.jobs.iter().filter(|job| spill::job_file_id(&job.id)).map(|job| job.id.clone()));
        let fresh = SystemTime::now() - Duration::from_millis(RETENTION_MS);
        let mut lost = Vec::new();
        let mut whole = listed.whole;
        for jobs in listed.jobs.chunks(CHUNK) {
            if jobs[0].at < fresh {
                self.log_index.fresh_known();
            }
            let began = tokio::time::Instant::now();
            let (records, read) = spill::read_records(lane, stop, dir, jobs.iter().map(|job| job.id.clone()).collect(), None).await;
            whole &= read;
            if stop.is_cancelled() {
                break;
            }
            let aged: HashSet<&str> = jobs.iter().filter(|job| job.aged).map(|job| job.id.as_str()).collect();
            let mut remove = Vec::new();
            for (id, record) in records {
                let aged = aged.contains(id.as_str()) && !self.holds_job(&id);
                let Some(record) = record else {
                    remove.extend(aged.then_some(id));
                    continue;
                };
                let kept = KeptJob { id, record };
                let owner = kept.owner();
                if aged && kept.is_over(self.alive.get(), self.process_starts.get()) {
                    self.log_index.remove(owner.as_str(), &kept.id);
                    remove.push(kept.id);
                } else if spill::job_file_id(&kept.id) {
                    if !self.log_index.found(owner.as_str(), &kept.id, spill::entry_of(&kept.record)) {
                        remove.push(kept.id);
                    } else if kept.left_running() {
                        lost.push(kept);
                    }
                }
            }
            removed &= spill::remove_jobs(lane, dir, remove).await;
            // What a reader waits for is read: the rest leaves the disk to others half of the time.
            if self.log_index.known() != Known::Nothing {
                tokio::select! {
                    () = mixdog_rt::time::sleep(began.elapsed()) => {}
                    () = stop.cancelled() => {}
                }
            }
        }
        if listed.unowned > 0 {
            tracing::info!(dir = %dir.display(), unowned = listed.unowned, "shell log sweep left files named like job logs that have no ownership record");
        }
        if whole && removed {
            spill::unmark_purged(lane, dir, listed.purged).await;
        }
        self.log_index.end(whole, &gone);
        (lost, whole)
    }

    /// Removes the logs and records of `owner`'s commands: its conversation is deleted, and nothing names them any more. Those
    /// a pass has not read yet go as it reads them, in the next start's when this one ends before that.
    pub async fn purge_logs(&self, owner: &ThreadId) {
        if owner.as_str().is_empty() {
            return;
        }
        let whole = self.log_index.known() == (Known::All { whole: true });
        let removed = self.purge_known(owner).await;
        if !(whole && removed) {
            spill::mark_purged(self.config.lanes.maintenance, &self.config.spill_dir, owner.as_str()).await;
            self.ensure_log_pass();
        }
    }

    /// Removes what is known of `owner`'s commands and their files; a pass that comes to more of them removes them too. Whether
    /// no file was left.
    async fn purge_known(&self, owner: &ThreadId) -> bool {
        let adopted: Vec<Arc<Job>> = lock(&self.adopted).extract_if(|_, job| &job.owner == owner).map(|(_, job)| job).collect();
        adopted.iter().for_each(|job| self.end_adopted_row(job));
        lock(&self.untold).retain(|_, kept| &kept.owner() != owner);
        let held: Vec<Arc<Job>> = lock(&self.jobs).values().filter(|job| &job.owner == owner).cloned().collect();
        for job in &held {
            if let Some(logs) = &job.logs {
                logs.purge().await;
            }
        }
        let mut ids = self.log_index.purge(owner.as_str());
        ids.extend(held.iter().map(|job| job.id.clone()));
        lock(&self.recovered_viewers).retain(|_, entry| &entry.owner != owner);
        spill::remove_jobs(self.config.lanes.maintenance, &self.config.spill_dir, ids).await
    }

    /// What `owner`'s results carried of its commands' output may no longer be in its conversation: the next reads and the ends
    /// give it again.
    pub fn forget_given(&self, owner: &str) {
        self.forget_where(owner, |_| true);
    }

    /// The results of `calls` do not reach the model as they were made.
    pub fn results_cut(&self, owner: &str, calls: &[String]) {
        self.forget_where(owner, |state| state.carried_by(calls));
    }

    fn forget_where(&self, owner: &str, of: impl Fn(&JobState) -> bool) {
        let jobs: Vec<Arc<Job>> = lock(&self.jobs).values().filter(|job| job.owner.as_str() == owner).cloned().collect();
        for job in jobs {
            let mut state = job.state();
            if of(&state) {
                state.forget_given();
            }
        }
    }
}

impl super::super::wake::EndNotices for ExecRuntime {
    fn forget_given(&self, thread: &ThreadId) {
        self.forget_given(thread.as_str());
    }

    fn take_whole(&self, thread: &ThreadId, execution_id: &str) -> Option<String> {
        self.get(thread, execution_id)?.state().whole_notice.take()
    }

    fn given_stands(&self, thread: &ThreadId, execution_id: &str) -> bool {
        self.get(thread, execution_id).is_some_and(|job| job.state().given_stands)
    }

    fn end_stored(&self, execution_id: &str) {
        let (runtime, id) = (self.weak.clone(), execution_id.to_owned());
        drop(mixdog_rt::spawn("shell-end-told", TaskClass::Work, async move {
            if let Some(runtime) = runtime.upgrade() {
                runtime.end_told(&id).await;
            }
        }));
    }

    fn of_earlier_run(&self, execution_id: &str) -> bool {
        lock(&self.untold).contains_key(execution_id)
    }

    fn app_closes(&self) {
        self.note_app_closes();
    }
}

impl KeptJob {
    /// Whether nothing of the job runs any more, as far as its record, `alive` and `starts` tell.
    fn is_over(&self, alive: Option<&Alive>, starts: Option<&ProcessStarts>) -> bool {
        if self.record.get("state").and_then(serde_json::Value::as_str) == Some("finished") {
            if self.record.get("processTreeGone") != Some(&false.into()) {
                return true;
            }
            // It ended and left processes: one of them that lives still is no younger than that end.
            let Some(alive) = alive else { return false };
            let reused = |pid: u32| starts.and_then(|starts| starts(pid)).zip(self.number("finishedAtMs")).is_some_and(|(process, end)| process > end);
            return !self.left_pids().any(|pid| pid > 0 && alive(pid) && !reused(pid));
        }
        let (Some(alive), false) = (alive, self.background()) else { return false };
        // A record that names no process of its own goes by the runtime that wrote it, unless that is this one, which does not
        // hold it.
        let of = if self.job_pid() > 0 { self.job_pid() } else { self.writer() };
        of == 0 || of == std::process::id() || !alive(of)
    }

    /// Whether the job still runs, or another process that runs it is there to end it: the core that wrote its record, over
    /// whose folder a second one started. A process younger than the job only got that core's id. The job's own process may be
    /// younger: a queued job is recorded as started before its process is.
    pub(super) fn may_run(&self, alive: &Alive, starts: Option<&ProcessStarts>) -> bool {
        let runs = |pid: u32| pid > 0 && alive(pid);
        let writer = self.writer();
        let reused = || starts.and_then(|starts| starts(writer)).zip(self.number("startedAtMs")).is_some_and(|(process, job)| process > job);
        runs(self.job_pid()) || (writer != std::process::id() && runs(writer) && !reused())
    }
}
