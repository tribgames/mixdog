//! Quiet check-ins: a background shell that writes nothing for a while gets its owner one task notification that is not a
//! completion, so a session that ended its turn while the shell runs looks at it again. The silence is the one `task read` and
//! `task list` show ([`Job::silent_ms`], from the process's start), counted from the owner's last check-in or its user's last
//! turn at the latest. One check-in waits in the owner's queue at a time, and a job's end takes its check-in back out; the
//! silence it waits for doubles per check-in, from [`CHECK_IN_FIRST_MS`] to [`CHECK_IN_LONGEST_MS`], until the owner's user
//! sends a new turn. A silent shell whose processes work ([`super::activity`]) gets none before [`CHECK_IN_LONGEST_MS`]: it
//! is only looked at again an interval later. The shell of an agent that has ended its turn gets one after
//! [`LEFT_WORKING_MS`] already: nobody else looks at it, and a loop that polls uses CPU time as a build does. The two are not
//! told apart: the check-in says that the processes are active and leaves it to the agent, which knows what the command is for.

use mixdog_rt::LaneToken;

use super::*;

/// The silence before an owner's first check-in, and before the first one after its user sent a turn.
pub const CHECK_IN_FIRST_MS: u64 = 10 * 60_000;
/// The longest silence a check-in waits for.
pub const CHECK_IN_LONGEST_MS: u64 = 80 * 60_000;
/// The silence after which a working shell of an agent that has ended its turn gets a check-in.
const LEFT_WORKING_MS: u64 = 20 * 60_000;
/// The status a check-in's notification carries: the task is not over.
pub const CHECK_IN_STATUS: &str = "check-in";
/// How long a silent shell is watched when its last reading is from before its silence, so what it used since may be from then.
const CONFIRM_MS: u64 = 2 * 60_000;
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
    /// The silent shells found working, by job, and when each is looked at again.
    working: HashMap<String, u64>,
}

impl CheckIns {
    fn new(prompts: u64) -> Self {
        Self { sent: 0, prompts, since: None, pending: None, working: HashMap::new() }
    }

    /// Takes a check-in for `job` as sent at `now`: its execution id.
    pub(super) fn told(&mut self, job: &Job, state: &mut JobState, now: u64) -> String {
        let task_id = format!("{}{CHECK_IN_MARK}{now}", job.id);
        state.check_in = Some(task_id.clone());
        self.since = Some(now);
        self.pending = Some((job.id.clone(), task_id.clone()));
        self.working.clear();
        task_id
    }
}

/// What the processes of the jobs a pass asked for used, by job; `None` for one that could not be read.
pub(super) type Readings = HashMap<String, Option<TreeUse>>;

/// What one look at an owner's background shells decided.
pub(super) enum CheckInPass {
    /// No background shell of the owner is running: the watcher ends.
    Done,
    /// Look again after this many milliseconds.
    Again(u64),
    /// Read what the processes of these jobs used, and pass again with it.
    Read(Vec<Arc<Job>>),
    /// Deliver `notification` for `job` as execution `task_id`, then look again after `again` milliseconds.
    Send { job: Arc<Job>, task_id: String, notification: String, again: u64 },
}

/// What the processes of a silent job did since it fell silent.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Seen {
    /// Nothing worth the name, or it cannot be told.
    Idle,
    Working,
    /// They worked, perhaps only before the silence.
    Unsure,
}

impl Job {
    /// Judges the reading `used` of a job silent for `silent_ms`, and keeps it for the next look.
    fn seen(&self, used: Option<TreeUse>, silent_ms: u64, now: u64) -> Seen {
        let Some(used) = used else { return Seen::Idle };
        let mut state = self.state();
        let started = state.spawned_ms.unwrap_or(0).max(self.started_ms);
        let (at, before) = state.looked.replace((now, used)).unwrap_or((started, TreeUse::default()));
        let silent_from = now.saturating_sub(silent_ms);
        if !used.worked_since(before, now.saturating_sub(at.max(silent_from))) {
            Seen::Idle
        } else if at < silent_from {
            Seen::Unsure
        } else {
            Seen::Working
        }
    }

    #[cfg(test)]
    pub(crate) fn activity_noted(&self) -> bool {
        self.state().looked.is_some()
    }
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
            owners.insert(owner.clone(), CheckIns::new(self.config.wake.user_prompts(owner)));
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
                // Between the looks for silence, the last lines are looked at for a prompt where one can wait.
                let wait = if cfg!(windows) { next.min(prompt::PROMPT_LOOK_MS) } else { next };
                let slept = tokio::select! {
                    () = mixdog_rt::time::sleep(Duration::from_millis(wait)) => true,
                    changed = prompted.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        false
                    }
                };
                let Some(runtime) = weak.upgrade() else { return };
                if slept && wait < next && runtime.look_for_prompt(&owner).await {
                    next -= wait;
                    continue;
                }
                let Some(again) = runtime.check_in(&owner).await else { return };
                next = again;
            }
        });
    }

    /// One look at `owner`'s background shells, delivering a check-in when one is due: how long until the next look, `None`
    /// once none runs.
    pub async fn check_in(&self, owner: &ThreadId) -> Option<u64> {
        let mut readings = Readings::new();
        loop {
            let gate = self.check_in_gate.lock().await;
            match self.check_in_pass(owner, &readings) {
                CheckInPass::Done => return None,
                CheckInPass::Again(next) => return Some(next),
                CheckInPass::Read(jobs) => {
                    drop(gate);
                    let used = self.read_activity(&jobs).await;
                    readings.extend(jobs.iter().map(|job| job.id.clone()).zip(used));
                }
                CheckInPass::Send { job, task_id, notification, again } => {
                    self.deliver_check_in(&job, &task_id, notification).await;
                    return Some(again);
                }
            }
        }
    }

    /// Hands a check-in on, under [`Self::check_in_gate`].
    pub(super) async fn deliver_check_in(&self, job: &Job, task_id: &str, notification: String) {
        if let Some(notifier) = &self.config.notifier {
            notifier.finished(&job.owner, "shell", task_id, CHECK_IN_STATUS, notification).await;
        }
    }

    /// What the processes of each of `jobs` used so far, all read at once; `None` where it cannot be told.
    pub(in crate::exec) async fn read_activity(&self, jobs: &[Arc<Job>]) -> Vec<Option<TreeUse>> {
        let handles: Vec<ProcessHandle> = jobs.iter().map(|job| job.handle.clone()).collect();
        let unread = vec![None; jobs.len()];
        let Some(watch) = self.config.survivors.clone() else { return unread };
        match self.config.lanes.maintenance.submit(&CancellationToken::new(), move |_| watch.used(&handles)) {
            Ok(reading) => reading.await.unwrap_or(unread),
            Err(_) => unread,
        }
    }

    /// Reads what `job` used as it moved to the background, so the first look at it knows what it used since.
    pub(super) fn note_activity(&self, job: &Arc<Job>) {
        if self.config.survivors.is_none() {
            return;
        }
        let (weak, job) = (self.weak.clone(), job.clone());
        mixdog_rt::spawn("shell-activity", TaskClass::Work, async move {
            let Some(runtime) = weak.upgrade() else { return };
            if let Some(Some(used)) = runtime.read_activity(std::slice::from_ref(&job)).await.pop() {
                job.state().looked.get_or_insert((runtime.now_ms(), used));
            }
        });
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

    /// `owner`'s running background shells, in the order they started.
    pub(super) fn background_shells(&self, owner: &ThreadId) -> Vec<Arc<Job>> {
        let provenance = self.provenance();
        let mut jobs: Vec<Arc<Job>> = lock(&self.jobs)
            .values()
            .filter(|job| &job.owner == owner && !job.survivors)
            .filter(|job| !provenance.as_ref().is_some_and(|p| p.is_completion_suppressed(owner.as_str(), Some(&job.id), None)))
            .cloned()
            .collect();
        jobs.retain(|job| {
            let state = job.state();
            state.promoted_ms.is_some() && state.spawned_ms.is_some() && !state.finished
        });
        jobs.sort_by_key(|job| job.started_ms);
        jobs
    }

    /// Whether `owner`'s last check-in may still wait in its queue; one seen gone from it is forgotten.
    pub(super) fn check_in_waits(&self, owner: &ThreadId, entry: &mut CheckIns) -> bool {
        if let Some((job_id, task_id)) = &entry.pending
            && self.config.wake.notification_queued(owner, task_id) == Some(false)
        {
            if let Some(job) = self.get_by_id(job_id) {
                let mut state = job.state();
                if state.check_in.as_ref() == Some(task_id) {
                    state.check_in = None;
                }
            }
            entry.pending = None;
        }
        entry.pending.is_some()
    }

    pub(super) fn check_in_pass(&self, owner: &ThreadId, readings: &Readings) -> CheckInPass {
        let now = self.now_ms();
        let prompts = self.config.wake.user_prompts(owner);
        // Read under the lock: a shell that joins after it finds the owner forgotten and starts a watcher.
        let mut owners = lock(&self.check_ins);
        let jobs = self.background_shells(owner);
        if jobs.is_empty() {
            owners.remove(owner);
            return CheckInPass::Done;
        }
        let entry = owners.entry(owner.clone()).or_insert_with(|| CheckIns::new(prompts));
        if prompts != entry.prompts {
            entry.prompts = prompts;
            entry.sent = 0;
            entry.since = Some(now);
            entry.working.clear();
        }
        let waits = self.check_in_waits(owner, entry);
        // Each running shell with its silence, and that silence counted from the last check-in or turn at the latest; the
        // longest first.
        let mut silent: Vec<(Arc<Job>, u64, u64)> = jobs
            .into_iter()
            .map(|job| {
                let silent_ms = job.silent_ms(&job.state(), now);
                let counted = entry.since.map_or(silent_ms, |at| silent_ms.min(now.saturating_sub(at)));
                (job, silent_ms, counted)
            })
            .collect();
        silent.sort_by_key(|(_, _, counted)| std::cmp::Reverse(*counted));
        let interval = check_in_interval_ms(entry.sent);
        let left = self.config.wake.agent_left(owner);
        let patience = if left { LEFT_WORKING_MS } else { CHECK_IN_LONGEST_MS };
        let due = silent.iter().take_while(|(_, _, counted)| *counted >= interval).count();
        // The next look: when the next shell falls due, or when one found working is looked at again.
        let mut again = silent.get(due).map_or(interval, |(_, _, counted)| interval - counted);
        if due == 0 {
            return CheckInPass::Again(again);
        }
        if waits {
            return CheckInPass::Again(interval);
        }
        let mut looked = Vec::new();
        for (index, (job, _, _)) in silent[..due].iter().enumerate() {
            match entry.working.get(&job.id).filter(|at| **at > now) {
                Some(at) => again = again.min(at - now),
                None => looked.push(index),
            }
        }
        let unread: Vec<Arc<Job>> = looked.iter().map(|index| &silent[*index].0).filter(|job| !readings.contains_key(&job.id)).cloned().collect();
        if !unread.is_empty() {
            return CheckInPass::Read(unread);
        }
        let mut sent = None;
        let mut working = HashSet::new();
        for index in looked {
            let (job, silent_ms, counted) = &silent[index];
            let seen = job.seen(readings.get(&job.id).copied().flatten(), *silent_ms, now);
            if seen == Seen::Working {
                working.insert(job.id.clone());
            }
            let wait = match seen {
                Seen::Unsure => CONFIRM_MS,
                Seen::Working if *counted < patience => interval.min(patience - counted),
                Seen::Idle | Seen::Working => {
                    sent.get_or_insert(index);
                    continue;
                }
            };
            entry.working.insert(job.id.clone(), now + wait);
            again = again.min(wait);
        }
        let Some(sent) = sent else { return CheckInPass::Again(again) };
        let (job, silent_ms, _) = &silent[sent];
        let task_id = {
            let mut state = job.state();
            if state.finished {
                return CheckInPass::Again(interval);
            }
            entry.told(job, &mut state, now)
        };
        entry.sent += 1;
        let mut others: Vec<&(Arc<Job>, u64, u64)> = silent.iter().filter(|(other, ms, _)| other.id != job.id && *ms >= CHECK_IN_FIRST_MS).collect();
        others.sort_by_key(|(other, ..)| other.started_ms);
        let others: Vec<String> = others
            .into_iter()
            .map(|(other, ms, _)| {
                let active = if working.contains(&other.id) { ", processes active" } else { "" };
                format!("- {} for {}{active}: {}", other.id, most_significant_duration(*ms), other.label())
            })
            .collect();
        let again = check_in_interval_ms(entry.sent);
        let notification = job.check_in_notification(*silent_ms, working.contains(&job.id), left, &others, again);
        CheckInPass::Send { job: job.clone(), task_id, notification, again }
    }
}
