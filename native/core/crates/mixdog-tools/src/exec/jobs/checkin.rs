//! Quiet check-ins: a background shell that writes nothing for a while gets its owner one task notification that is not a
//! completion, so a session that ended its turn while the shell runs looks at it again. The silence is the one `task read` and
//! `task list` show ([`Job::silent_ms`], from the process's start), counted from the owner's last check-in or its user's last
//! turn at the latest. One check-in waits in the owner's queue at a time, and a job's end takes its check-in back out; the
//! silence it waits for doubles per check-in, from [`CHECK_IN_FIRST_MS`] to [`CHECK_IN_LONGEST_MS`], until the owner's user
//! sends a new turn.

use super::*;

/// The silence before an owner's first check-in, and before the first one after its user sent a turn.
pub const CHECK_IN_FIRST_MS: u64 = 10 * 60_000;
/// The longest silence a check-in waits for.
pub const CHECK_IN_LONGEST_MS: u64 = 80 * 60_000;
/// The status a check-in's notification carries: the task is not over.
pub const CHECK_IN_STATUS: &str = "check-in";
/// Between the job's id and the time, in the execution id of its check-in.
const CHECK_IN_MARK: &str = ":check-in:";

/// The job whose check-in `execution_id` is; `None` for any other execution.
pub fn checked_in_job(execution_id: &str) -> Option<&str> {
    let (job, at) = execution_id.rsplit_once(CHECK_IN_MARK)?;
    (!job.is_empty() && at.parse::<u64>().is_ok()).then_some(job)
}

/// The silence the next check-in waits for after `sent` check-ins since the owner's user last sent a turn.
pub fn check_in_interval_ms(sent: u32) -> u64 {
    CHECK_IN_FIRST_MS.saturating_mul(1u64 << sent.min(16)).min(CHECK_IN_LONGEST_MS)
}

/// One owner's check-ins, kept while a watcher looks at its shells.
pub(super) struct CheckIns {
    /// Sent since the owner's user last sent a turn, which `prompts` (the hub's count of the user's prompts) tells.
    sent: u32,
    prompts: u64,
    /// When the last check-in went or the user last sent a turn: no shell counts as silent for longer than since then.
    since: Option<u64>,
    /// The check-in that may still wait in the owner's queue, as its job's id and its execution id, until the queue is seen
    /// without it; while it may, no other goes.
    pending: Option<(String, String)>,
}

/// What one look at an owner's background shells decided.
pub(super) enum CheckInPass {
    /// No background shell of the owner is running: the watcher ends.
    Done,
    /// Look again after this many milliseconds.
    Again(u64),
    /// Deliver `notification` for `job` as execution `task_id`, then look again after `again` milliseconds.
    Send { job: Arc<Job>, task_id: String, notification: String, again: u64 },
}

impl ExecRuntime {
    /// Starts the watcher of `owner`'s background shells unless one runs. It looks again when the next check-in may be due,
    /// and at once when a user sends a prompt, so the waits start over from the user's turn.
    pub(super) fn watch_check_ins(&self, owner: &ThreadId) {
        {
            let mut owners = lock(&self.check_ins);
            if owners.contains_key(owner) {
                return;
            }
            owners.insert(owner.clone(), CheckIns { sent: 0, prompts: self.config.wake.user_prompts(owner), since: None, pending: None });
        }
        #[cfg(test)]
        if !self.check_in_watchers.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let weak = self.weak.clone();
        let owner = owner.clone();
        let mut prompted = self.config.wake.prompt_updates();
        mixdog_rt::spawn("shell-check-in", TaskClass::Work, async move {
            let mut next = CHECK_IN_FIRST_MS;
            loop {
                tokio::select! {
                    () = mixdog_rt::time::sleep(Duration::from_millis(next)) => {}
                    changed = prompted.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                }
                let Some(runtime) = weak.upgrade() else { return };
                let Some(again) = runtime.check_in(&owner).await else { return };
                next = again;
            }
        });
    }

    /// One look at `owner`'s background shells, delivering a check-in when one is due: how long until the next look, `None`
    /// once none runs.
    pub async fn check_in(&self, owner: &ThreadId) -> Option<u64> {
        let _gate = self.check_in_gate.lock().await;
        match self.check_in_pass(owner) {
            CheckInPass::Done => None,
            CheckInPass::Again(next) => Some(next),
            CheckInPass::Send { job, task_id, notification, again } => {
                if let Some(notifier) = &self.config.notifier {
                    notifier.finished(&job.owner, "shell", &task_id, CHECK_IN_STATUS, notification).await;
                }
                Some(again)
            }
        }
    }

    /// Takes `task_id`'s check-in back out of its owner's queue, as an undo that discards the job does.
    pub async fn withdraw_check_in(&self, task_id: &str) {
        if let Some(job) = self.get_by_id(task_id) {
            self.withdraw_job_check_in(&job).await;
        }
    }

    /// Takes `job`'s check-in back out of its owner's queue, once the one being delivered has landed.
    pub(super) async fn withdraw_job_check_in(&self, job: &Job) {
        if job.state().check_in.is_none() {
            return;
        }
        let _gate = self.check_in_gate.lock().await;
        let Some(task_id) = job.state().check_in.take() else { return };
        if let Some(entry) = lock(&self.check_ins).get_mut(&job.owner)
            && entry.pending.as_ref().is_some_and(|(_, pending)| *pending == task_id)
        {
            entry.pending = None;
        }
        if let Some(notifier) = &self.config.notifier {
            notifier.withdraw(&job.owner, &task_id).await;
        }
    }

    /// How many owners' check-ins are kept.
    #[cfg(test)]
    pub(crate) fn check_in_owners(&self) -> usize {
        lock(&self.check_ins).len()
    }

    pub(super) fn check_in_pass(&self, owner: &ThreadId) -> CheckInPass {
        let now = self.now_ms();
        let hub = &self.config.wake;
        let prompts = hub.user_prompts(owner);
        let mut owners = lock(&self.check_ins);
        let entry = owners.entry(owner.clone()).or_insert_with(|| CheckIns { sent: 0, prompts, since: None, pending: None });
        if prompts != entry.prompts {
            entry.prompts = prompts;
            entry.sent = 0;
            entry.since = Some(now);
        }
        if let Some((job_id, task_id)) = &entry.pending
            && hub.notification_queued(owner, task_id) == Some(false)
        {
            if let Some(job) = self.get_by_id(job_id) {
                let mut state = job.state();
                if state.check_in.as_ref() == Some(task_id) {
                    state.check_in = None;
                }
            }
            entry.pending = None;
        }
        let provenance = self.provenance();
        let mut jobs: Vec<Arc<Job>> = lock(&self.jobs)
            .values()
            .filter(|job| &job.owner == owner && !job.survivors)
            .filter(|job| !provenance.as_ref().is_some_and(|p| p.is_completion_suppressed(owner.as_str(), Some(&job.id), None)))
            .cloned()
            .collect();
        jobs.sort_by_key(|job| job.started_ms);
        // Each running shell with its silence, and that silence counted from the last check-in or turn at the latest.
        let silent: Vec<(Arc<Job>, u64, u64)> = jobs
            .into_iter()
            .filter_map(|job| {
                let silent_ms = {
                    let state = job.state();
                    (state.promoted_ms.is_some() && state.spawned_ms.is_some() && !state.finished).then(|| job.silent_ms(&state, now))?
                };
                let counted = entry.since.map_or(silent_ms, |at| silent_ms.min(now.saturating_sub(at)));
                Some((job, silent_ms, counted))
            })
            .collect();
        if silent.is_empty() {
            owners.remove(owner);
            return CheckInPass::Done;
        }
        let interval = check_in_interval_ms(entry.sent);
        let Some(quietest) = quietest(silent.iter().map(|(job, _, counted)| (job.id.clone(), *counted)), interval as f64) else { return CheckInPass::Done };
        if !quietest.hung {
            return CheckInPass::Again(interval - quietest.silent_ms);
        }
        if entry.pending.is_some() {
            return CheckInPass::Again(interval);
        }
        let Some((job, silent_ms, _)) = silent.iter().find(|(job, ..)| job.id == quietest.task_id) else { return CheckInPass::Done };
        let task_id = format!("{}{CHECK_IN_MARK}{now}", job.id);
        {
            let mut state = job.state();
            if state.finished {
                return CheckInPass::Again(interval);
            }
            state.check_in = Some(task_id.clone());
        }
        let others: Vec<String> = silent
            .iter()
            .filter(|(other, ms, _)| other.id != job.id && *ms >= CHECK_IN_FIRST_MS)
            .map(|(other, ms, _)| format!("- {} for {}: {}", other.id, most_significant_duration(*ms), label_of(&other.command)))
            .collect();
        entry.sent += 1;
        entry.since = Some(now);
        entry.pending = Some((job.id.clone(), task_id.clone()));
        let again = check_in_interval_ms(entry.sent);
        let notification = job.check_in_notification(*silent_ms, &others, again);
        CheckInPass::Send { job: job.clone(), task_id, notification, again }
    }
}
