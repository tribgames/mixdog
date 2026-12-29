//! One job: its record (`Job`), its mutable state (`JobState`), and the model-facing text read from it.

use mixdog_protocol::text_class::shell_task_name;

use super::*;

#[derive(Clone)]
pub(super) enum SharedText {
    Static(&'static str),
    Shared(Arc<str>),
}

impl SharedText {
    pub(super) fn from_string(text: String) -> Self {
        Self::Shared(Arc::<str>::from(text))
    }

    pub(super) fn as_str(&self) -> &str {
        match self {
            Self::Static(s) => s,
            Self::Shared(s) => s,
        }
    }

    #[cfg(test)]
    pub(super) fn shared_ptr(&self) -> Option<*const u8> {
        match self {
            Self::Static(_) => None,
            Self::Shared(s) => Some(s.as_ptr()),
        }
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        match self {
            Self::Static(_) => 0,
            Self::Shared(s) => s.len(),
        }
    }
}

pub(super) struct FinishedTail {
    pub(super) body: SharedText,
    pub(super) empty: bool,
    pub(super) digest: TailDigest,
}

impl FinishedTail {
    pub(super) fn empty() -> Self {
        Self { body: SharedText::Static("(no output)"), empty: true, digest: TailDigest::default() }
    }

    /// The same output, for the task that takes over from its job.
    pub(super) fn replay(&self) -> Self {
        Self { body: self.body.clone(), empty: self.empty, digest: TailDigest::default() }
    }

    pub(super) fn render(&self, options: &ReadOptions) -> String {
        if options.initial && self.empty {
            return String::new();
        }
        if options.digest {
            let header = escape_harness_tags(&self.digest.render(Some(self.body.as_str()), options.initial));
            return format!("{header}\n\n{}", self.body.as_str());
        }
        self.body.as_str().to_owned()
    }

    pub(super) fn render_empty_delta(options: &ReadOptions) -> String {
        if options.initial {
            return String::new();
        }
        if options.digest {
            let header = escape_harness_tags(&TailDigest::default().render(None, options.initial));
            return format!("{header}\n\n(no new output)");
        }
        "(no new output)".to_owned()
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self, exclude_ptr: Option<*const u8>) -> usize {
        let body = if exclude_ptr.is_some() && self.body.shared_ptr() == exclude_ptr { 0 } else { self.body.retained_bytes() };
        body + self.digest.retained_bytes()
    }
}

pub(super) struct JobState {
    pub(super) stdout: Stream,
    pub(super) stderr: Stream,
    pub(super) viewer: ViewerLog,
    pub(super) exit: Option<ProcessExit>,
    pub(super) finished: bool,
    pub(super) finished_ms: Option<u64>,
    pub(super) finished_at: Option<tokio::time::Instant>,
    /// The tool call returned while the process kept running.
    pub(super) detached: bool,
    /// The unseen output at completion, returned by the next read until its owner has it ([`Job::pending_completion_output`]).
    pub(super) completion_output: Option<SharedText>,
    /// Pre-rendered tail replay for a finished detached job whose raw stream buffers were released.
    pub(super) finished_tail: Option<FinishedTail>,
    pub(super) acknowledged: bool,
    notice_sent: bool,
    /// No completion notice is pending and none will ever be sent.
    pub(super) undeliverable: bool,
    /// A survivors task ended by `task cancel` (its registry state; the processes may still run, see `confirmed`).
    pub(super) cancelled: bool,
    /// A survivors task whose observer returned its result (`run` resolved): only a natural end has one.
    pub(super) survivor_result: bool,
    /// The survivors are confirmed gone (by the observer or by a kill's re-observation).
    pub(super) confirmed: bool,
    /// When the command moved to the background; the task row starts there.
    pub(super) promoted_ms: Option<u64>,
    /// When the process last wrote to stdout or stderr.
    pub(super) last_output_ms: Option<u64>,
    /// The command wrote past [`OUTPUT_DISK_CAP`] and was killed for it.
    pub(super) output_capped: bool,
    /// Its cancel was asked for ([`Job::cancel_queued`]).
    pub(super) cancel_asked: bool,
    /// Another runtime started it, and only that one held its output and its process.
    pub(super) out_of_reach: bool,
    /// Cancels a queued shell task before or during its admission wait.
    pub(super) queued_cancel: Option<CancellationToken>,
    /// Terminal outcome of a queued task that ended before a process exited (cancelled while queued or spawn failed).
    pub(super) terminal_override: Option<ExitFacts>,
    /// Whether this job has opened (or recovered) spill log files on disk; `false` while queued before spawn.
    pub(super) has_logs: bool,
    /// Stdin write error recorded before killing the child so detached jobs fail instead of reading as cancelled.
    input_failure: Option<String>,
    /// Monotonic time of the last non-empty viewer output delivery, used to pace running reads.
    last_viewer_emit: Option<tokio::time::Instant>,
    /// Launch provenance carried through promotion, survivors, and completion delivery.
    pub(super) provenance: Option<mixdog_core_api::work_provenance::LaunchProvenance>,
    /// The job's execution lease: handed on to the survivors that outlive its process, else ended by its settlement
    /// ([`Job::settle`]).
    pub(super) lease: Option<mixdog_core_api::work_provenance::WorkLease>,
    /// Set while a finished detached job is handing off to tracked survivors so viewer reads do
    /// not observe a transient non-running state during completion delivery.
    pub(super) continuing_survivors: bool,
    /// Tracked survivors job that replaced this finished job under the same task id.
    pub(super) survivor_successor: Option<Arc<Job>>,
    /// Of a survivors task: how the command itself ended, and when.
    pub(super) command_end: Option<(ExitFacts, Option<u64>)>,
    /// The processes a detached command left running as it ended ([`process_words`]), told in its completion.
    pub(super) left_running: Option<String>,
    /// Raised to end the wait for the look its end takes at what the command left running; `Some` only during it.
    pub(super) look: Option<CancellationToken>,
    /// The processes the command left running as it ended, by the look its end took.
    pub(super) seen_survivors: Option<Survivors>,
    /// When the process started, for a task that waited for an execution slot first (`None` while it waits); 0 for a task
    /// whose process started with it. Its silence counts from here.
    pub(super) spawned_ms: Option<u64>,
    /// The execution id of the quiet check-in delivered for this running job ([`super::checkin`]), withdrawn from the
    /// owner's queue when the job ends.
    pub(super) check_in: Option<String>,
    /// The stream (0 stdout, 1 stderr) the process last wrote to.
    pub(super) last_stream: usize,
    /// The last reading of what the processes use that a check-in was judged by, and when it was taken ([`super::activity`]).
    pub(super) looked: Option<(u64, TreeUse)>,
    pub(super) prompt: prompt::PromptLook,
    /// The lead of the owner cancels it ([`Job::cancelled_by_lead`]).
    by_lead: bool,
    /// A person's part in the command, as the model reads it ([`super::ask`]).
    pub(super) input: Option<InputNote>,
    /// The last native code a PowerShell script in a pseudo-terminal left behind while it ended well itself.
    pub(super) last_exit_code: Option<i32>,
    /// Where the output stood (`writes` of the prompt's last line) when a person last answered or closed a prompt, and how surely
    /// that one asked: the same is not asked again.
    pub(super) dealt_with: Option<(u64, ask::PromptCertainty)>,
    /// The calls whose results carried its output to the owner ([`ReadOptions::call`]).
    pub(super) carriers: Vec<String>,
    /// The end's notice leaves out what earlier results gave, and the owner's conversation still holds them.
    pub(super) given_stands: bool,
    /// That notice with all of the output, until the owner's queue takes it ([`super::super::wake::EndNotices`]).
    pub(super) whole_notice: Option<String>,
}

impl JobState {
    pub(super) fn new(oem: Option<Label>) -> Self {
        Self {
            stdout: Stream::new(oem),
            stderr: Stream::new(oem),
            viewer: ViewerLog::new(oem),
            exit: None,
            finished: false,
            finished_ms: None,
            finished_at: None,
            detached: false,
            completion_output: None,
            finished_tail: None,
            acknowledged: false,
            notice_sent: false,
            undeliverable: false,
            cancelled: false,
            survivor_result: false,
            confirmed: false,
            promoted_ms: None,
            last_output_ms: None,
            output_capped: false,
            cancel_asked: false,
            out_of_reach: false,
            queued_cancel: None,
            terminal_override: None,
            has_logs: true,
            input_failure: None,
            last_viewer_emit: None,
            provenance: None,
            lease: None,
            continuing_survivors: false,
            survivor_successor: None,
            command_end: None,
            left_running: None,
            look: None,
            seen_survivors: None,
            spawned_ms: Some(0),
            check_in: None,
            last_stream: 0,
            looked: None,
            prompt: prompt::PromptLook::default(),
            by_lead: false,
            input: None,
            last_exit_code: None,
            dealt_with: None,
            carriers: Vec::new(),
            given_stands: false,
            whole_notice: None,
        }
    }

    /// What the owner was given of the output counts as given no more: all of it is new again, to the next read and the end.
    pub(super) fn forget_given(&mut self) {
        self.carriers.clear();
        self.given_stands = false;
        match &self.finished_tail {
            Some(tail) if self.completion_output.is_some() => self.completion_output = Some(tail.body.clone()),
            Some(_) => {}
            None => {
                self.stdout.forget_given();
                self.stderr.forget_given();
            }
        }
    }

    pub(super) fn carried_by(&self, calls: &[String]) -> bool {
        self.carriers.iter().any(|call| calls.contains(call))
    }

    /// One chunk of the process's output: kept, and `true` once, when the two logs together pass `cap` and the process
    /// is to be killed for it (`SHELL_OUTPUT_DISK_CAP`).
    pub(super) fn take_output(&mut self, index: usize, bytes: &[u8], now_ms: u64, cap: u64) -> bool {
        let target = if index == 1 { &mut self.stderr } else { &mut self.stdout };
        target.push(bytes);
        self.viewer.push(index, bytes);
        self.last_output_ms = Some(now_ms);
        self.last_stream = usize::from(index == 1);
        let over = !self.output_capped && self.stdout.end() + self.stderr.end() > cap;
        self.output_capped |= over;
        over
    }

    #[cfg(test)]
    pub(super) fn retained_output_bytes(&self) -> usize {
        let completion_ptr = self.completion_output.as_ref().and_then(SharedText::shared_ptr);
        let completion = self.completion_output.as_ref().map_or(0, SharedText::retained_bytes);
        let tail = self.finished_tail.as_ref().map_or(0, |tail| tail.retained_bytes(completion_ptr));
        self.stdout.retained_bytes() + self.stderr.retained_bytes() + self.viewer.retained_bytes() + completion + tail
    }
}

pub struct Job {
    pub id: String,
    pub command: String,
    /// What the agent wrote, where the command that runs was made from it.
    pub(super) written: Option<String>,
    /// What the agent says the command does, as the call gave it ([`ExecRuntime::described`]).
    pub(super) description: Option<String>,
    /// Whether the command is written for PowerShell.
    pub(super) powershell: bool,
    pub cwd: String,
    pub owner: ThreadId,
    pub handle: ProcessHandle,
    /// The job's own process (`record.pid` of `shell-job-records.mjs`; 0 for a job with none: survivors, a recovered record
    /// naming none), which the restart reconcile asks the operating system about.
    pub pid: u32,
    pub started_ms: u64,
    /// The run limit (0: none), to say how much of it was left when the task was promoted.
    pub time_limit_ms: u64,
    /// The turn review of the call that started the task: its end happens outside any call
    /// context but is still a boundary for the folder it ran in.
    pub review: Option<Arc<dyn TurnReviewApi>>,
    pub stdout_log: PathBuf,
    pub stderr_log: PathBuf,
    /// The writer of the two logs (none for a survivors task), read for what they lack.
    pub(super) logs: Option<spill::LogWriter>,
    /// A task tracking the survivors of a finished command: it has no process of its own, no
    /// logs, and ends when the last survivor exits.
    pub survivors: bool,
    /// The launching call's completion hook (a worker turn's own queue), tried before the owner's
    /// default delivery.
    pub notify: Option<ToolNotify>,
    /// A job a runtime that is gone ran, read back from its ownership record (`recovered: true`): how the record says
    /// it ended.
    pub(super) recovered: Option<ExitFacts>,
    /// Incarnation of this job's row in `TaskRegistry` (`None` for recovered or unregistered jobs).
    pub(in crate::exec) incarnation: Option<TaskIncarnation>,
    pub(super) state: Mutex<JobState>,
    pub(super) settled: watch::Sender<bool>,
    pub(super) output_changed: watch::Sender<u64>,
    pub(super) delivered_changed: Option<watch::Sender<u64>>,
    pub(super) mask: Arc<std::sync::OnceLock<CommandMask>>,
    /// Set for a command that runs interactively.
    pub(super) pty: ask::PtySlot,
    pub(super) rerun: ask::RerunSlot,
}

/// The member of a completion's card that names who ended the command, when that was not its owner or the user.
const ENDED_BY: &str = "endedBy";
const LEAD: &str = "lead";

/// Whether `card` is of a command that the lead of its owner cancelled: the lead has the answer of its own call, so an owner that
/// has reported is not woken for it.
pub fn ended_by_lead(card: &serde_json::Value) -> bool {
    card.get(ENDED_BY).and_then(serde_json::Value::as_str) == Some(LEAD)
}

fn iso(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(i64::try_from(ms).unwrap_or(i64::MAX)).map(|t| t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()).unwrap_or_default()
}

pub(super) fn escape_field(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The processes a finished command left, as `java.exe (pid 12), node.exe (pid 14)`; plain words where none can be named.
pub(super) fn process_words(processes: &[(u32, String)]) -> String {
    const SHOWN: usize = 8;
    if processes.is_empty() {
        return "processes it started".to_owned();
    }
    let named = processes.iter().take(SHOWN).map(|(pid, name)| format!("{} (pid {pid})", mixdog_js::js_words(name).collect::<Vec<_>>().join(" ")));
    let more = processes.len().saturating_sub(SHOWN);
    named.chain((more > 0).then(|| format!("{more} more"))).collect::<Vec<_>>().join(", ")
}

impl Job {
    /// What the logs lack: a log whose write failed or stalled holds the output only up to the
    /// byte named, though the result points at it for the rest. `None` while both are whole.
    pub fn log_note(&self) -> Option<String> {
        let gaps = self.logs.as_ref()?.gaps();
        let lines: Vec<String> = [("stdout", gaps[0]), ("stderr", gaps[1])]
            .into_iter()
            .filter_map(|(name, gap)| {
                gap.map(|at| format!("[log incomplete] the {name} log lacks this command's output from byte {at} on: a write to it failed or stalled"))
            })
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// The writer of the logs, which may hold its output back from them still.
    pub(in crate::exec) fn held_logs(&self) -> Option<&spill::LogWriter> {
        self.logs.as_ref()
    }

    pub(super) fn state(&self) -> MutexGuard<'_, JobState> {
        lock(&self.state)
    }

    pub fn status(&self) -> JobStatus {
        self.status_locked(&self.state())
    }

    /// How the job ended: a queued-before-spawn outcome, a recovered record, or its process's exit.
    pub(super) fn end_of(&self, state: &JobState) -> Option<ExitFacts> {
        if let Some(end) = &state.terminal_override {
            return Some(end.clone());
        }
        match &self.recovered {
            Some(end) => Some(end.clone()),
            None => state.exit.as_ref().map(|exit| self.facts_of(state, exit)),
        }
    }

    /// How the command of a survivors task ended, and when; `None` once the task was cancelled, whose end is that.
    fn command_end(&self, state: &JobState) -> Option<(ExitFacts, Option<u64>)> {
        state.command_end.clone().filter(|_| !state.cancelled)
    }

    /// The status a reader is shown: of a command that ended and left processes running, how it ended.
    pub fn shown_status(&self) -> JobStatus {
        let state = self.state();
        self.command_end(&state).map_or_else(|| self.status_locked(&state), |(end, _)| end.status)
    }

    /// Whether the command has ended and its task follows the processes it left.
    pub(in crate::exec) fn command_ended(&self) -> bool {
        self.survivors || self.state().continuing_survivors
    }

    /// Whether processes the command left when it ended are not known to be gone.
    pub(super) fn left_processes(&self) -> bool {
        self.command_ended() && !self.state().confirmed
    }

    /// The call that waits for the ended command is cancelled: it settles with what is known of what the command left.
    pub(crate) fn stop_look(&self) {
        if let Some(look) = &self.state().look {
            look.cancel();
        }
    }

    pub(crate) fn seen_survivors(&self) -> Option<Survivors> {
        self.state().seen_survivors
    }

    /// The lead of the agent that runs this command cancels it: its end says so beside the agent's notice ([`ended_by_lead`]).
    pub(crate) fn cancelled_by_lead(&self) {
        self.state().by_lead = true;
    }

    /// Every cancel of a running command begins here: cancels a queued shell job's admission wait; `true` when the job was
    /// started as a queued task.
    pub(crate) fn cancel_queued(&self) -> bool {
        let token = {
            let mut state = self.state();
            state.cancel_asked = true;
            state.queued_cancel.clone()
        };
        match token {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    /// What a reader is told of a command another runtime started, whose output and process nothing here reaches.
    pub(in crate::exec) fn out_of_reach(&self) -> Option<&'static str> {
        self.state().out_of_reach.then_some("started before the app restarted: its output cannot be read and it cannot be cancelled")
    }

    pub fn is_running(&self) -> bool {
        !self.state().finished
    }

    /// The cause a failed job ended with (`task.error` of the task list); `None` for any other end.
    pub fn failure_error(&self) -> Option<String> {
        let state = self.state();
        let end = self.command_end(&state).map(|(end, _)| end).or_else(|| self.end_of(&state));
        end.filter(|end| end.status == JobStatus::Failed).and_then(|end| end.error).filter(|error| !error.is_empty())
    }

    /// A survivors task cancelled whose processes are not yet confirmed gone: it keeps being terminated.
    pub(crate) fn termination_pending(&self) -> bool {
        let state = self.state();
        self.survivors && state.finished && state.cancelled && !state.confirmed
    }

    /// The survivors task that took over this job's id when its command ended with processes still running.
    pub(crate) fn survivor_successor(&self) -> Option<Arc<Job>> {
        self.state().survivor_successor.clone()
    }

    /// Whether a survivors task keeps its command's output, the command having been a task itself.
    pub(crate) fn keeps_output(&self) -> bool {
        self.state().finished_tail.is_some()
    }

    /// The result body of a survivors task read: its command's output as last read, where the command was a task itself (a
    /// foreground one gave its output with the call). Once the last process ended there is nothing new, except for an explicit
    /// tail or a result still `owed`; Node renders a body whenever a result object exists, and only a natural end has one
    /// (`readShellTaskOutput` with no log paths: `(no new output)`, `(no output)` for an explicit tail).
    pub(crate) fn survivor_body(&self, tail: bool, owed: bool) -> String {
        let state = self.state();
        if let Some(kept) = state.finished_tail.as_ref().filter(|_| tail || owed || !state.finished) {
            return kept.body.as_str().to_owned();
        }
        if !state.survivor_result {
            return String::new();
        }
        if tail { "(no output)" } else { "(no new output)" }.to_owned()
    }

    pub fn exit(&self) -> Option<ProcessExit> {
        self.state().exit
    }

    pub fn is_settled(&self) -> bool {
        *self.settled.borrow()
    }

    pub async fn settled(&self) {
        let mut rx = self.settled.subscribe();
        // The sender lives in `self`, so the wait ends only on the value.
        let _ = rx.wait_for(|done| *done).await;
    }

    pub fn provenance(&self) -> Option<mixdog_core_api::work_provenance::LaunchProvenance> {
        self.state().provenance.clone()
    }

    pub fn set_provenance(&self, provenance: mixdog_core_api::work_provenance::LaunchProvenance) {
        self.state().provenance = Some(provenance);
    }

    /// The job runs on `lease` until it settles ([`Self::settle`]); a job already settled lets it go at once.
    pub fn hold(&self, lease: mixdog_core_api::work_provenance::WorkLease) {
        let late = {
            let mut state = self.state();
            if self.is_settled() { Some(lease) } else { state.lease.replace(lease) }
        };
        drop(late);
    }

    /// The job's end, whichever path it took: its waiters are told, and its execution lease, unless survivors took it, ends.
    pub(super) fn settle(&self) {
        let (lease, at) = {
            let mut state = self.state();
            self.settled.send_replace(true);
            (state.lease.take(), state.finished_ms)
        };
        if let Some(lease) = lease {
            match at {
                Some(at) => lease.end_at(at),
                None => drop(lease),
            }
        }
    }

    /// Hands the running job to the background. `false` when it has already finished.
    pub fn detach(&self, now_ms: u64) -> bool {
        let prov = {
            let mut state = self.state();
            if state.finished {
                return false;
            }
            state.detached = true;
            state.promoted_ms = Some(now_ms);
            if let Some(p) = state.provenance.as_mut() {
                p.promoted = true;
            }
            state.provenance.clone()
        };
        if let Some(logs) = &self.logs {
            logs.describe(self.background_record(self.pid, now_ms, prov.as_ref()));
        }
        true
    }

    /// `publishShellJobRecord`: the record names the background task and its owner, so a runtime that does not hold the
    /// job (after a restart) answers for it.
    pub(super) fn background_record(
        &self,
        pid: u32,
        started_ms: u64,
        provenance: Option<&mixdog_core_api::work_provenance::LaunchProvenance>,
    ) -> serde_json::Map<String, serde_json::Value> {
        let mut fields = serde_json::Map::new();
        fields.insert("background".into(), true.into());
        fields.insert("ownerSessionId".into(), self.owner.as_str().into());
        fields.insert("command".into(), self.command.clone().into());
        if let Some(description) = &self.description {
            fields.insert("description".into(), description.clone().into());
        }
        fields.insert("cwd".into(), self.cwd.clone().into());
        fields.insert("pid".into(), pid.into());
        fields.insert("startedAtMs".into(), started_ms.into());
        if let Some(p) = provenance {
            if let Some(turn) = &p.turn_id {
                fields.insert("turnId".into(), turn.clone().into());
            }
            if let Some(call) = &p.tool_call_id {
                fields.insert("toolCallId".into(), call.clone().into());
            }
            if let Some(parent) = &p.parent_task_id {
                fields.insert("parentTaskId".into(), parent.clone().into());
            }
            if !p.runtime_id.is_empty() {
                fields.insert("runtimeId".into(), p.runtime_id.clone().into());
            }
        }
        fields
    }

    /// `commands_only`: not one of which only processes it left run.
    pub(super) fn counts_as_active(&self, commands_only: bool) -> bool {
        let state = self.state();
        (state.promoted_ms.is_some() || self.survivors) && !state.finished && !(commands_only && self.survivors)
    }

    /// The task started when it moved to the background, not when the process did.
    fn shown_started(&self, state: &JobState) -> u64 {
        state.promoted_ms.unwrap_or(self.started_ms)
    }

    /// Records a stdin script-write failure before killing the child so detached/queued jobs report
    /// the input failure rather than cancellation.
    pub(in crate::exec) fn mark_input_failure(&self, message: String) {
        let mut state = self.state();
        if !state.finished && state.input_failure.is_none() {
            state.input_failure = Some(message);
        }
    }

    /// `exit_facts`, with the cause of a time-limit kill saying how much of the limit was left at
    /// promotion (`timed out after 985 ms`).
    pub(super) fn facts_of(&self, state: &JobState, exit: &ProcessExit) -> ExitFacts {
        let mut facts = exit_facts(exit);
        if let (true, Some(promoted)) = (facts.timed_out && self.time_limit_ms > 0, state.promoted_ms) {
            let left = self.remaining_time_limit_ms(promoted);
            facts.error = Some(format!("timed out after {left} ms"));
        }
        if state.output_capped {
            facts.mark_output_capped();
        }
        if !facts.timed_out
            && let Some(message) = &state.input_failure
        {
            facts.status = JobStatus::Failed;
            facts.exit_code = None;
            facts.signal = None;
            facts.error = Some(message.clone());
        }
        facts
    }

    pub(in crate::exec) fn remaining_time_limit_ms(&self, promoted: u64) -> u64 {
        self.time_limit_ms.saturating_sub(promoted.saturating_sub(self.started_ms)).max(1)
    }

    pub(in crate::exec) fn foreground_streams<T>(&self, f: impl FnOnce([ForegroundStream<'_>; 2]) -> T) -> T {
        let state = self.state();
        f([ForegroundStream { stream: &state.stdout, log: &self.stdout_log }, ForegroundStream { stream: &state.stderr, log: &self.stderr_log }])
    }

    #[cfg(test)]
    pub(in crate::exec) fn test_with_output(stdout: &[u8], stderr: &[u8]) -> Self {
        let mut state = JobState::new(None);
        if !stdout.is_empty() {
            state.stdout.push(stdout);
            state.viewer.push(0, stdout);
        }
        if !stderr.is_empty() {
            state.stderr.push(stderr);
            state.viewer.push(1, stderr);
        }
        state.stdout.trim_finished();
        state.stderr.trim_finished();
        state.viewer.finish();
        state.finished = true;
        let (settled, _) = watch::channel(true);
        Self {
            id: "test-job".into(),
            command: "test".into(),
            written: None,
            description: None,
            powershell: false,
            cwd: ".".into(),
            owner: ThreadId::from("t1"),
            handle: ProcessHandle("test-job".into()),
            pid: 0,
            started_ms: 0,
            time_limit_ms: 0,
            review: None,
            stdout_log: PathBuf::from("test.stdout.log"),
            stderr_log: PathBuf::from("test.stderr.log"),
            logs: None,
            survivors: false,
            notify: None,
            recovered: None,
            incarnation: None,
            state: Mutex::new(state),
            settled,
            output_changed: watch::channel(0).0,
            delivered_changed: None,
            mask: Arc::default(),
            pty: ask::PtySlot::new(),
            rerun: ask::RerunSlot::new(),
        }
    }

    pub fn notify_output_changed(&self) {
        self.output_changed.send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    pub fn output_updates(&self) -> watch::Receiver<u64> {
        self.output_changed.subscribe()
    }

    pub fn viewer_tail_lines(&self, max_lines: usize, max_bytes: usize) -> String {
        let next = {
            let state = self.state();
            match &state.survivor_successor {
                Some(next) => next.clone(),
                None => return state.viewer.tail_lines(max_lines, max_bytes),
            }
        };
        next.viewer_tail_lines(max_lines, max_bytes)
    }

    pub(super) fn viewer_pace_remaining(&self) -> Duration {
        let pace = Duration::from_millis(VIEWER_OUTPUT_PACE_MS);
        let Some(last) = self.state().last_viewer_emit else {
            return Duration::ZERO;
        };
        pace.saturating_sub(tokio::time::Instant::now().saturating_duration_since(last))
    }

    pub(super) fn mark_viewer_emitted(&self) {
        self.state().last_viewer_emit = Some(tokio::time::Instant::now());
    }

    pub(super) fn viewer_running(&self) -> bool {
        let next = {
            let state = self.state();
            match &state.survivor_successor {
                Some(next) => next.clone(),
                None => return !state.finished || state.continuing_survivors,
            }
        };
        next.viewer_running()
    }

    pub fn read_viewer_output(&self, offset: u64) -> JobOutputChunk {
        let next = {
            let state = self.state();
            match &state.survivor_successor {
                Some(next) => next.clone(),
                None => {
                    let running = !state.finished || state.continuing_survivors;
                    let end = self.end_of(&state);
                    let status = if running {
                        JobStatus::Running
                    } else if let Some(ref facts) = end {
                        facts.status
                    } else {
                        self.status_locked(&state)
                    };
                    let exit_code = if running { None } else { end.and_then(|facts| facts.exit_code) };
                    let (text, offset, next_offset, truncated) = state.viewer.read_from(offset);
                    return JobOutputChunk { found: true, running, status: status.as_str().to_owned(), exit_code, text, offset, next_offset, truncated };
                }
            }
        };
        next.read_viewer_output(offset)
    }

    /// An owned snapshot for compaction, which can be held across an archive write.
    pub fn captured(&self) -> (String, String) {
        self.foreground_streams(|[out, err]| (out.capture().into_owned(), err.capture().into_owned()))
    }

    /// Whether memory dropped the start of either stream: `captured` then holds only the end of it, and only the log the
    /// whole.
    pub fn spilled(&self) -> bool {
        let state = self.state();
        state.stdout.spilled || state.stderr.spilled
    }

    /// The bytes both streams produced, those memory dropped included.
    pub fn captured_bytes(&self) -> usize {
        let state = self.state();
        (state.stdout.end() + state.stderr.end()) as usize
    }

    /// Both streams whole, read from their logs, for a capture whose start memory dropped (Node reads a spilled capture
    /// back from disk). `None` when a log lacks output or is not as long as its stream.
    pub async fn captured_from_logs(&self, lane: InteractiveIo, cancel: &CancellationToken) -> Option<(String, String)> {
        if self.log_note().is_some() {
            return None;
        }
        let (ends, oems) = {
            let state = self.state();
            ([state.stdout.end(), state.stderr.end()], [state.stdout.oem, state.stderr.oem])
        };
        spill::read_capture_logs(lane, cancel, [self.stdout_log.clone(), self.stderr_log.clone()], ends, oems).await
    }

    /// Output not yet delivered, in the shared delivery shape (`readShellTaskOutput`). Moves the
    /// cursors unless `tail` replays.
    pub fn read_output(&self, options: ReadOptions) -> String {
        let mut state = self.state();
        self.read_output_locked(&mut state, options)
    }

    pub(super) fn read_output_locked(&self, state: &mut JobState, options: ReadOptions) -> String {
        if let Some(tail) = &state.finished_tail {
            return if options.tail { tail.render(&options) } else { FinishedTail::render_empty_delta(&options) };
        }
        self.read_streams_locked(state, &options, false).0
    }

    /// The lines earlier results cut out, before what is `new` since: whole when memory holds them and one delivery has room for
    /// them beside it, else by their numbers and log.
    fn owed_sections(&self, state: &JobState, new: &str) -> Vec<String> {
        let owed: Vec<_> = [("stdout", &state.stdout, &self.stdout_log), ("stderr", &state.stderr, &self.stderr_log)]
            .into_iter()
            .filter_map(|(name, stream, log)| Some((format!("[{name}, {} cut out of earlier results", stream.owed_lines()?), stream.owed_text(), log)))
            .collect();
        let texts: Option<Vec<&str>> = owed.iter().map(|(_, text, _)| text.as_deref()).collect();
        let room = delivery_full_chars() as usize;
        let texts = texts.filter(|texts| mixdog_js::utf16_len(new) + texts.iter().map(|text| mixdog_js::utf16_len(text)).sum::<usize>() <= room);
        match texts {
            Some(texts) => owed.iter().zip(texts).map(|((head, ..), text)| format!("{head}]\n{text}")).collect(),
            None => owed.iter().map(|(head, _, log)| format!("{head}, full log: {}]", shown_path(log))).collect(),
        }
    }

    /// Captures the terminal unread completion output and immutable tail replay for a finished
    /// detached job, sharing one allocation when both are identical, then releases raw stream buffers.
    /// Beside it, when earlier results gave some of the output, what the end gives without them.
    pub(super) fn capture_detached_completion_locked(&self, state: &mut JobState) -> (SharedText, Option<SharedText>) {
        state.stdout.go_on_from_told();
        state.stderr.go_on_from_told();
        let same_as_tail = state.stdout.cursor.offset == 0
            && state.stderr.cursor.offset == 0
            && state.stdout.end() <= FULL_READ_BYTES as u64
            && state.stderr.end() <= FULL_READ_BYTES as u64;
        let given = state.stdout.cursor.offset > 0 || state.stderr.cursor.offset > 0;
        let (completion_body, completion_empty, completion_digest) =
            self.read_streams_locked(state, &ReadOptions { terminal: true, ..ReadOptions::default() }, same_as_tail);
        let completion = if completion_empty { SharedText::Static("(no new output)") } else { SharedText::from_string(completion_body) };
        let finished_tail = if same_as_tail {
            let body = if completion_empty { SharedText::Static("(no output)") } else { completion.clone() };
            FinishedTail { body, empty: completion_empty, digest: completion_digest }
        } else {
            let (tail_body, tail_empty, tail_digest) =
                self.read_streams_locked(state, &ReadOptions { tail: true, terminal: true, ..ReadOptions::default() }, true);
            let body = if tail_empty {
                SharedText::Static("(no output)")
            } else if !completion_empty && tail_body == completion.as_str() {
                completion.clone()
            } else {
                SharedText::from_string(tail_body)
            };
            FinishedTail { body, empty: tail_empty, digest: tail_digest }
        };
        // Nothing new after output already read is not the same as a command that wrote nothing.
        let completion = if completion_empty && finished_tail.empty { SharedText::Static("(no output)") } else { completion };
        let mut sections = self.owed_sections(state, completion.as_str());
        let completion = if sections.is_empty() {
            completion
        } else {
            sections.push(completion.as_str().to_owned());
            SharedText::from_string(sections.join("\n"))
        };
        state.completion_output = Some(completion.clone());
        let whole = given.then(|| finished_tail.body.clone());
        state.given_stands = given;
        state.finished_tail = Some(finished_tail);
        state.stdout.release_detached_finished();
        state.stderr.release_detached_finished();
        (completion, whole)
    }

    fn read_streams_locked(&self, state: &mut JobState, options: &ReadOptions, need_digest: bool) -> (String, bool, TailDigest) {
        let replay = options.tail;
        let mut growth = Vec::new();
        let mut sections: Vec<(String, Piece<'static>)> = Vec::new();
        let mut covered = Vec::new();
        for (name, stream, log) in [("stdout", &mut state.stdout, &self.stdout_log), ("stderr", &mut state.stderr, &self.stderr_log)] {
            let StreamRead { section, range, seen, shown } = read_stream(name, stream, log, options);
            if section.is_some() {
                covered.push((name, seen, shown));
            }
            sections.extend(section);
            growth.push(range);
        }
        let fixed: usize = sections.iter().map(|(p, _)| mixdog_js::utf16_len(p)).sum::<usize>() + 2 * sections.len().saturating_sub(1);
        let (prefixes, pieces): (Vec<String>, Vec<Piece>) = sections.into_iter().unzip();
        let (bodies, gaps): (Vec<String>, Vec<Gaps>) = fit_pieces_and_gaps(&pieces, fixed).into_iter().unzip();
        // The end's own reads are made for no call: what they cut is named where they cut it, not owed.
        if let Some(call) = &options.call {
            for ((name, seen, shown), gaps) in covered.iter().zip(&gaps) {
                let stream = if *name == "stderr" { &mut state.stderr } else { &mut state.stdout };
                stream.note_carried(*seen, shown, gaps);
            }
            state.carriers.push(call.clone());
        }
        let empty = prefixes.is_empty();
        if options.initial && empty {
            return (String::new(), true, TailDigest::default());
        }
        let body = if empty {
            if replay { "(no output)" } else { "(no new output)" }.to_owned()
        } else {
            prefixes.iter().zip(bodies).map(|(prefix, body)| format!("{prefix}{body}")).collect::<Vec<_>>().join("\n\n")
        };
        if options.digest {
            let body_ref = (!empty).then_some(body.as_str());
            let digest = TailDigest::from_growth(&growth, body_ref);
            let text = escape_harness_tags(&format!("{}\n\n{body}", digest.render(body_ref, options.initial)));
            return (text, empty, TailDigest::default());
        }
        let text = escape_harness_tags(&body);
        let digest = if need_digest { TailDigest::from_growth(&growth, (!empty).then_some(text.as_str())) } else { TailDigest::default() };
        (text, empty, digest)
    }

    fn notify_delivered_changed(&self) {
        if let Some(tx) = &self.delivered_changed {
            tx.send_modify(|rev| *rev = rev.wrapping_add(1));
        }
    }

    /// Whether this job's completion notice was sent or its result was acknowledged.
    pub fn delivered(&self) -> bool {
        let state = self.state();
        state.acknowledged || state.notice_sent
    }

    /// Whether no completion notice is pending for this job and none will ever be sent.
    pub fn undeliverable(&self) -> bool {
        let state = self.state();
        !state.acknowledged && !state.notice_sent && state.undeliverable
    }

    pub fn acknowledged(&self) -> bool {
        self.state().acknowledged
    }

    pub fn acknowledge(&self) {
        let changed = {
            let mut state = self.state();
            let was_delivered = state.acknowledged || state.notice_sent;
            state.acknowledged = true;
            state.undeliverable = false;
            !was_delivered
        };
        if changed {
            self.notify_delivered_changed();
        }
    }

    pub(super) fn mark_notice_sent(&self) {
        let changed = {
            let mut state = self.state();
            let was_delivered = state.acknowledged || state.notice_sent;
            state.notice_sent = true;
            state.undeliverable = false;
            !was_delivered
        };
        if changed {
            self.notify_delivered_changed();
        }
    }

    pub(super) fn mark_undeliverable(&self) {
        let changed = {
            let mut state = self.state();
            if state.acknowledged || state.notice_sent || state.undeliverable {
                false
            } else {
                state.undeliverable = true;
                true
            }
        };
        if changed {
            self.notify_delivered_changed();
        }
    }

    /// The remainder a finished job's completion notice carries. A read gives it once, and again while it is `owed`: the owner's
    /// conversation does not hold it, whatever was sent.
    pub fn pending_completion_output(&self, owed: bool) -> Option<String> {
        let state = self.state();
        if state.finished && (owed || !state.acknowledged) { state.completion_output.as_ref().map(|output| output.as_str().to_owned()) } else { None }
    }

    /// How long a running job has been silent, as a warning once past the threshold:
    /// derived on read from the last output, never fired by a timer.
    pub fn silence_note(&self, now_ms: u64) -> Option<String> {
        let state = self.state();
        if state.finished {
            return None;
        }
        describe_silence(self.silent_ms(&state, now_ms))
    }

    /// [`Self::quiet_ms`]; none while a person is asked on a card, the owner being told of that by itself, nor of output nobody
    /// here sees.
    pub(super) fn silent_ms(&self, state: &JobState, now_ms: u64) -> u64 {
        if state.out_of_reach || state.input.as_ref().is_some_and(InputNote::asked) { 0 } else { self.quiet_ms(state, now_ms) }
    }

    /// Milliseconds since the task last wrote output, floored at when it became a task and when its process started.
    pub(super) fn quiet_ms(&self, state: &JobState, now_ms: u64) -> u64 {
        let since = state.last_output_ms.unwrap_or(0).max(self.shown_started(state)).max(state.spawned_ms.unwrap_or(0));
        now_ms.saturating_sub(since)
    }

    /// `owner_tool`: the shell's own start notice, beside the call that names the command; otherwise a task read.
    pub fn render(&self, owner_tool: bool, body: Option<&str>) -> String {
        self.render_with(owner_tool, body, None, None)
    }

    /// `render`, with the silence warning of a running task read (`output_silence:`) and the processes a finished command left
    /// (`notification:`, a field every reader of these blocks knows as one of its head).
    pub fn render_with(&self, owner_tool: bool, body: Option<&str>, silence: Option<&str>, left: Option<&str>) -> String {
        let (status, facts, finished_ms, last_exit_code, input) = {
            let state = self.state();
            let (status, facts, finished_ms) = match self.command_end(&state).filter(|_| !owner_tool) {
                Some((end, at)) => (end.status, Some(end), if state.finished { state.finished_ms } else { at }),
                None => (self.status_locked(&state), self.end_of(&state), state.finished_ms),
            };
            (status, facts, finished_ms, state.last_exit_code, state.input.clone())
        };
        let include_result = body.is_some();
        let mut lines = vec!["background task".to_owned(), format!("task_id: {}", self.id)];
        if !owner_tool {
            lines.push("surface: shell".into());
        }
        if !include_result && !owner_tool {
            lines.push(format!("label: {}", self.label()));
        }
        lines.push(format!("status: {}", status.as_str()));
        if let Some(facts) = &facts {
            if let Some(code) = facts.exit_code {
                lines.push(format!("exit_code: {code}"));
            }
            if let Some(code) = last_exit_code {
                lines.push(format!("note: final $LASTEXITCODE={code}"));
            }
            if facts.timed_out {
                lines.push("timed_out: true".into());
            }
            if let Some(signal) = &facts.signal {
                lines.push(format!("signal: {signal}"));
            }
        }
        if !owner_tool || finished_ms.is_some() {
            lines.push(format!("started: {}", iso(self.shown_started(&self.state()))));
        }
        if let Some(ms) = finished_ms {
            lines.push(format!("finished: {}", iso(ms)));
        }
        if let Some(error) = facts.as_ref().and_then(|f| f.error.as_ref()) {
            lines.push(format!("error: {error}"));
        } else if self.survivors && self.state().cancelled {
            // A survivors task has no exit of its own; Node's `cancelBackgroundTask(taskId, 'cancelled by task control')` is its error.
            lines.push("error: cancelled by task control".into());
        }
        if let Some(input) = input {
            lines.push(format!("input: {}", input.text()));
        }
        if let Some(silence) = silence {
            lines.push(format!("output_silence: {silence}"));
        }
        if let Some(left) = left {
            lines.push(format!("notification: the command has ended but left running: {left}; task cancel ends them"));
        }
        if self.recovered.is_some() {
            lines.push("recovered: true".into());
        }
        let logs = {
            let state = self.state();
            state.has_logs && (!self.survivors || state.finished_tail.is_some())
        };
        if logs {
            lines.push(self.logs_line());
            lines.extend(self.log_note());
        }
        if let Some(body) = body {
            if !body.is_empty() {
                lines.push(String::new());
                lines.push(body.to_owned());
            } else if status == JobStatus::Completed && !self.survivors {
                lines.push(String::new());
                lines.push("(no result body — use read for full output)".into());
            }
        }
        lines.join("\n")
    }

    pub(super) fn status_locked(&self, state: &JobState) -> JobStatus {
        match (self.end_of(state), state.finished) {
            (Some(end), true) => end.status,
            (None, true) if self.survivors && state.cancelled => JobStatus::Cancelled,
            (None, true) if self.survivors => state.command_end.as_ref().map_or(JobStatus::Completed, |(end, _)| end.status),
            (None, true) => JobStatus::Failed,
            _ => JobStatus::Running,
        }
    }

    /// The two log paths collapsed to one line when they differ only by the stream name.
    fn logs_line(&self) -> String {
        let (out, err) = (shown_path(&self.stdout_log), shown_path(&self.stderr_log));
        match (out.strip_suffix(".stdout.log"), err.strip_suffix(".stderr.log")) {
            (Some(a), Some(b)) if a == b => format!("logs: {a}.{{stdout,stderr}}.log"),
            _ => format!("stdout: {out}\nstderr: {err}"),
        }
    }

    /// A detached job's end (`notifyToolCompletion`): the launching call's hook first, and only a
    /// declined delivery (`false`) falls back to the owner's notifier. The meta is the completion's
    /// identity the receiver files it under. The report goes with a hold of its own on the turn loops waiting on the job.
    /// Whether it was handed to anyone.
    pub(super) async fn report_finished(
        &self,
        notifier: Option<&dyn TaskNotifier>,
        provenance: Option<&dyn mixdog_core_api::work_provenance::WorkProvenance>,
        status: &str,
        notification: String,
    ) -> bool {
        if provenance.is_some_and(|p| p.is_completion_suppressed(self.owner.as_str(), Some(&self.id), None)) {
            self.mark_undeliverable();
            return false;
        }
        let card = self.notice_card(status);
        if let Some(notify) = &self.notify {
            let exit_code = self.end_of(&self.state()).and_then(|facts| facts.exit_code);
            let meta = serde_json::json!({
                "type": "shell_task_result",
                "execution_surface": "shell",
                "execution_id": self.id,
                "status": status,
                "instruction": completion_instruction(status, exit_code),
                "caller_session_id": self.owner.as_str(),
                "card": card,
            });
            if notify.deliver(&notification, &meta) {
                self.mark_notice_sent();
                return true;
            }
        }
        let Some(notifier) = notifier else {
            self.mark_undeliverable();
            return false;
        };
        let hold = provenance.and_then(|prov| prov.hold(&self.id));
        if notifier.finished_held(&self.owner, "shell", &self.id, self.incarnation, status, notification, Some(card), hold).await {
            self.mark_notice_sent();
        }
        true
    }

    /// The command as the agent wrote it, for a person who judges by it.
    pub(super) fn written_command(&self) -> String {
        self.masked(self.written.as_ref().unwrap_or(&self.command))
    }

    fn masked(&self, text: &str) -> String {
        registry::masked(&self.mask, &self.owner, text)
    }

    /// The description the owner gave the command, for a person.
    pub(super) fn shown_description(&self) -> Option<String> {
        self.description.as_ref().map(|description| self.masked(description))
    }

    /// What its owner and a person know the command by: the description the owner gave it, else what the command runs.
    fn shown_name(&self) -> String {
        self.shown_description().unwrap_or_else(|| row_label(&self.written_command(), self.powershell))
    }

    pub fn label(&self) -> String {
        label_of(&self.shown_name())
    }

    /// What another session is told of the command, after what is said of it; nothing without one. That session did not write
    /// the command and judges whether to stop it, so it reads the command itself behind a description.
    pub(in crate::exec) fn label_suffix(&self) -> String {
        let named = [Some(self.shown_name()), self.description.is_some().then(|| self.masked(&self.command))];
        let label = label_of(&named.into_iter().flatten().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(": "));
        if label.is_empty() { label } else { format!(": {label}") }
    }

    /// What the card of the result that started or left this task shows and its text leaves out (`task_start_card_text`).
    pub fn start_card(&self) -> serde_json::Value {
        serde_json::json!({ "label": self.label(), "started": iso(self.shown_started(&self.state())) })
    }

    /// What the completion's card shows and its note leaves out (`completion_card_text`): the sentence with the first 160
    /// characters of what the note names the command by, the exit, the log and the time it took.
    pub(super) fn notice_card(&self, status: &str) -> serde_json::Value {
        let state = self.state();
        let exit_code = self.end_of(&state).and_then(|facts| facts.exit_code);
        let flat = mixdog_js::js_words(&self.shown_name()).collect::<Vec<_>>().join(" ");
        let command = if mixdog_js::utf16_len(&flat) > 160 { format!("{}…", flat.chars().take(160).collect::<String>()) } else { flat };
        let tail = if command.is_empty() { String::new() } else { format!(": {command}") };
        let mut card = serde_json::json!({ "summary": format!("{}{tail}", completion_instruction(status, exit_code)) });
        if state.by_lead && status == JobStatus::Cancelled.as_str() {
            card[ENDED_BY] = LEAD.into();
        }
        if self.survivors {
            return card;
        }
        if let Some(code) = exit_code {
            card["exitCode"] = code.to_string().into();
        }
        if state.has_logs {
            card["outputFile"] = shown_path(&self.stdout_log).into();
        }
        let duration = state.finished_ms.map(|f| format_duration(f.saturating_sub(self.shown_started(&state))));
        let lead: Vec<String> = [exit_code.map(|c| format!("exit code: {c}")), duration.map(|d| format!("duration: {d}"))].into_iter().flatten().collect();
        if !lead.is_empty() {
            card["lead"] = lead.join(", ").into();
        }
        card
    }

    /// The check-in pushed to the owner of a running job that wrote nothing for `silent_ms` (not a completion): what to do
    /// about it, whether its processes work all the same (`working`), whether the owner is an agent that ended its turn (`left`),
    /// the owner's other silent shells as `others` lines, and the silence the next check-in waits for (`next_ms`).
    pub(super) fn check_in_notification(&self, silent_ms: u64, working: bool, left: bool, others: &[String], next_ms: u64) -> String {
        let working = if working { " Its processes are active: they use CPU time or move data, so it works or runs in an endless loop." } else { "" };
        let left =
            if left { " You ended your turn while it runs: if it only waits for something that has happened or is no longer needed, cancel it." } else { "" };
        let mut result = format!(
            "This is a check-in; the task is still running.{working}{left} Read its output (task read task_id: {}, or its log file) and look at its processes. If it is stuck, cancel it (task cancel) and do the work another way. If it is making progress or is meant to keep running (a server, a watcher), leave it and end the turn with no text at all, an empty reply. If you await it and it is meant to keep running, first take that back (task unawait), because this session counts as working while you do. The next check-in comes after another {} minutes without output, later while its processes work.",
            self.id,
            next_ms / 60_000
        );
        if !others.is_empty() {
            result.push_str(&format!("\n\nOther background shells without output:\n{}", others.join("\n")));
        }
        self.running_notification(silent_ms, &result)
    }

    /// The check-in of a job whose last output line is the prompt `line`, unanswered for `silent_ms`.
    pub(super) fn prompt_notification(&self, silent_ms: u64, line: &str) -> String {
        let result = format!(
            "This is a check-in; the task is still running. It appears to wait for an answer: its last output line reads as a prompt, it wrote nothing since, and its processes are idle. Nobody can type into a background shell: cancel it (task cancel), then run it again with the answer given up front (a flag such as --yes, an argument, or piped input). If it needs no answer, leave it and end the turn with no text at all, an empty reply.\n\nPrompt: {line}"
        );
        self.running_notification(silent_ms, &result)
    }

    /// The one check-in of a job whose question to the user has no answer yet.
    pub(super) fn unanswered_notification(&self, silent_ms: u64) -> String {
        let limit = if self.time_limit_ms > 0 { " Its run limit counts again." } else { "" };
        let result = format!(
            "This is a check-in; the task is still running. It asked the user a question, who has not answered yet. The command still waits, and the user can still answer.{limit} Do not cancel it for this and do not run it again: go on with other work, or end the turn. This is told once; its completion arrives on its own."
        );
        self.running_notification(silent_ms, &result)
    }

    /// The envelope of a check-in, with `result` as its guidance.
    fn running_notification(&self, silent_ms: u64, result: &str) -> String {
        let has_logs = self.state().has_logs;
        let label = self.label();
        let command = if label.is_empty() { String::new() } else { format!(": {label}") };
        let summary =
            format!("Check-in, not a completion: background shell task {} wrote no output for {}{command}", self.id, most_significant_duration(silent_ms));
        let mut out = vec![
            "<task-notification>".to_owned(),
            format!("<task-id>{}</task-id>", escape_field(&self.id)),
            "<status>running</status>".to_owned(),
            format!("<summary>{}</summary>", escape_field(&summary)),
        ];
        if has_logs {
            out.push(format!("<output-file>{}</output-file>", escape_field(&shown_path(&self.stdout_log))));
        }
        out.push(format!("<result>\n{}\n</result>", escape_field(result)));
        out.push("</task-notification>".to_owned());
        out.join("\n")
    }

    pub(in crate::exec) fn last_exit_code(&self) -> Option<i32> {
        self.state().last_exit_code
    }

    /// `renderShellCompletionNotice` for the survivors task that ended on its own.
    pub(super) fn survivors_notification(&self) -> String {
        [
            "<task-notification>".to_owned(),
            format!("<task-id>{}</task-id>", escape_field(&self.id)),
            "<status>completed</status>".to_owned(),
            "<exit-code>n/a</exit-code>".to_owned(),
            format!("<summary>{}</summary>", escape_field(&shell_task_name(&self.shown_name()))),
            format!("<result>\nRetrieve output with task read (task_id: {}) only if it has not already been received.\n</result>", self.id),
            "</task-notification>".to_owned(),
        ]
        .join("\n")
    }

    /// The completion notification pushed to the owner (`renderShellCompletionEnvelope`).
    pub(super) fn notification(&self, output: &str) -> String {
        let state = self.state();
        let Some(facts) = self.end_of(&state) else { return String::new() };
        let duration = state.finished_ms.map(|f| f.saturating_sub(self.shown_started(&state))).filter(|ms| *ms >= NOTICE_DURATION_MS);
        let duration = duration.map(|ms| format!("duration: {}", format_duration(ms))).unwrap_or_default();
        let result = [duration.as_str(), output].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
        let status = facts.status.as_str();
        let mut out = vec!["<task-notification>".to_owned(), format!("<task-id>{}</task-id>", escape_field(&self.id)), format!("<status>{status}</status>")];
        match facts.exit_code {
            Some(0) if facts.status == JobStatus::Completed => {}
            Some(code) => out.push(format!("<exit-code>{code}</exit-code>")),
            None if facts.status == JobStatus::Completed => out.push("<exit-code>n/a</exit-code>".to_owned()),
            None => {}
        }
        if let Some(code) = state.last_exit_code {
            out.push(format!("<note>final $LASTEXITCODE={code}</note>"));
        }
        if let Some(input) = &state.input {
            out.push(format!("<input>{}</input>", input.text()));
        }
        out.push(format!("<summary>{}</summary>", escape_field(&shell_task_name(&self.shown_name()))));
        if state.has_logs {
            // Output that is here names its log itself where it is cut.
            if matches!(output, "" | "(no output)" | "(no new output)") {
                out.push(format!("<output-file>{}</output-file>", escape_field(&shown_path(&self.stdout_log))));
            }
            if let Some(note) = self.log_note() {
                out.push(escape_field(&note));
            }
        }
        if let Some(left) = &state.left_running {
            out.push(escape_field(&format!(
                "[still running] The command has ended but left running: {left}. They stay under this task id: task cancel ends them, and their end is reported."
            )));
        }
        if !result.is_empty() {
            out.push(format!("<result>\n{result}\n</result>"));
        }
        if let (JobStatus::Failed, Some(error)) = (facts.status, &facts.error) {
            out.push(format!("<error>{}</error>", escape_field(error)));
        }
        out.push("</task-notification>".into());
        out.join("\n")
    }
}
