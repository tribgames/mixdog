//! The questions running commands ask a person. A command run interactively ([`super::super::pty_text`]) that asks
//! ([`PromptCertainty`]) has one open prompt here, shown to every client; the first person's reply takes it, a later one is told
//! whose it was, and output or the command's end withdraws it. An unanswered prompt ends nothing: it stays open while the command
//! waits. The model never answers: it reads only that the command waits, was answered or was stopped. An ordinary command found
//! waiting ([`super::prompt`]) has nothing that could type an answer, so a person can only stop it or have it run again
//! interactively.

use std::sync::OnceLock;

use mixdog_core_api::domain::process::OutputFilter;
use mixdog_core_api::domain::process::PtyInput;
use mixdog_rt::LaneToken;
use tokio::time::Instant;

use super::super::invocation::POWERSHELL_LAST_EXIT_MARKER_PREFIX;
use super::super::invocation::extract_powershell_last_exit_code;
use super::super::pty_text::LastLine;
use super::super::pty_text::PtyText;
use super::*;

/// How long nothing may move behind a line that reads as a question before it counts as waiting.
const QUIET: Duration = Duration::from_millis(700);
/// The time between the two looks at what the processes use, while they work doubled up to [`LOOK_LONGEST`].
const LOOK: Duration = Duration::from_millis(300);
const LOOK_LONGEST: Duration = Duration::from_secs(5);
/// How often a terminal that tells it is asked whether it hides what is typed: no output tells when that begins.
const LOOK_AT_INPUT: Duration = Duration::from_secs(1);
/// The system tells whether a program reads its terminal ([`ProcessManager::pty_is_read`]).
const TELLS_READS: bool = cfg!(target_os = "linux");
/// How soon lines that may still change are looked at again.
const SETTLING: Duration = Duration::from_millis(250);
/// How long the deadlines of a command stand still for one question to a person; a sign-in the user is handed waits as long.
const ANSWER_WAIT: Duration = Duration::from_secs(15 * 60);
/// The most a prompt shows of its command, and the longest answer, in UTF-16 units.
const SHOWN_COMMAND: usize = 2_000;
const LONGEST_ANSWER: usize = 4_096;
/// The ended prompts kept to tell a late reply what became of its prompt.
const ENDED_KEPT: usize = 64;

static YES_NO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[\[(]\s*(?:y|yes)\s*[/,|]\s*no?\s*[\])]").expect("static pattern"));
pub(super) static ANY_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:press|hit)\s+\W?(?:any key|a key|enter|return)\b|아무\s*키|엔터").expect("static pattern"));
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:otp|2fa|mfa|totp)\b|\b(?:one[- ]time|verification|authenticat\w+|security|two[- ]factor|\d{1,2}[- ]digit)\b.*\b(?:code|password|pin)\b|\bcode\b.*\b\d{1,2}[- ]digits?\b|인증\s*(?:코드|번호)|認証コード|验证码")
        .expect("static pattern")
});
static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)pass\s?(?:word|phrase|code)|\b(?:pin|secret|token|api[ _-]?key|private key)\b|비밀\s*번호|암호|패스워드|パスワード|密码|密碼")
        .expect("static pattern")
});
/// `choice`'s own list (`[Y,N]?`).
static ONE_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[\w(?:,\w)+\]\?$").expect("static pattern"));

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PromptKind {
    YesNo,
    Text,
    Password,
    Code,
    /// Any key or Enter goes on.
    Key,
}

impl PromptKind {
    pub fn secret(self) -> bool {
        matches!(self, Self::Password | Self::Code)
    }

    pub(super) fn of(line: &str) -> Self {
        if YES_NO.is_match(line) {
            Self::YesNo
        } else if ANY_KEY.is_match(line) {
            Self::Key
        } else if CODE.is_match(line) {
            Self::Code
        } else if SECRET.is_match(line) {
            Self::Password
        } else {
            Self::Text
        }
    }
}

/// How surely a command asks a person.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum PromptCertainty {
    /// It was silent and idle for long behind a line that may ask, or reads its terminal behind one that does not say so.
    Maybe,
    /// The line reads as a request, or the terminal hides what is typed.
    Asked,
}

/// One question a command waits on.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ShellPrompt {
    /// Names this one asking: the same command's next question has another.
    pub id: String,
    pub task_id: String,
    pub owner: ThreadId,
    /// What the agent says the command does, when its call said it.
    pub description: Option<String>,
    pub command: String,
    pub cwd: String,
    pub question: String,
    /// What the command said to the previous answer.
    pub reply: Option<String>,
    pub kind: PromptKind,
    /// A `Maybe` turns into an `Asked` under the same id when its terminal begins to hide what is typed.
    pub certainty: PromptCertainty,
    /// It takes an answer; `false` for an ordinary command, which can only be stopped or run again.
    pub interactive: bool,
    /// [`PromptReply::RunInteractively`] is offered.
    pub can_rerun: bool,
    pub asked_ms: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PromptEnd {
    Answered,
    /// A person closed it: the command waits on, and its next question is asked.
    Dismissed,
    Stopped,
    RunAgain,
    /// The command went on or ended by itself.
    Withdrawn,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EndedPrompt {
    pub id: String,
    pub owner: ThreadId,
    pub end: PromptEnd,
    /// The device the person's reply came from.
    pub by: Option<String>,
}

/// A typed secret. It never prints.
pub struct TypedSecret(pub String);

impl std::fmt::Debug for TypedSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

#[derive(Debug)]
pub enum PromptReply {
    /// The answer to a prompt that is no secret. It does not print either: what a question asks for may not have been told.
    Text(TypedSecret),
    /// The private answer any interactive prompt takes: what is typed is kept from every store, whatever the question said.
    Secret(TypedSecret),
    Dismiss,
    Stop,
    RunInteractively,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PromptOutcome {
    Accepted,
    /// The prompt had ended.
    Ended(EndedPrompt),
    /// No such prompt: an old one, or one of an earlier run of the core.
    Gone,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PromptRefusal {
    /// The answer to a secret prompt came the ordinary way.
    SecretOnly,
    /// The prompt does not offer this.
    NotOffered,
    /// Too long, or more than one line.
    BadAnswer,
}

/// What the model reads of the person's part in a command.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(in crate::exec) enum InputNote {
    /// A [`PromptCertainty::Maybe`] stands.
    MayWait,
    Waiting,
    /// The deadlines no longer stand still for the question, which still does.
    Unanswered,
    /// The run limit ended the command at its question.
    NeverAnswered,
    Answered,
    Stopped,
    RunAgain(String),
}

impl InputNote {
    pub(in crate::exec) fn text(&self) -> String {
        match self {
            Self::MayWait => "may be waiting for the user, who is shown its last line".to_owned(),
            Self::Waiting => "waiting for the user".to_owned(),
            Self::Unanswered => "the user has not answered yet; the command still waits".to_owned(),
            Self::NeverAnswered => "the user had not answered when its run limit was reached".to_owned(),
            Self::Answered => "answered by the user".to_owned(),
            Self::Stopped => "stopped by the user at its question".to_owned(),
            Self::RunAgain(id) => {
                format!("stopped by the user at its question and run again interactively as task {id}, whose completion arrives on its own")
            }
        }
    }

    /// A person ended the command at its question.
    pub(in crate::exec) fn ended(&self) -> bool {
        matches!(self, Self::Stopped | Self::RunAgain(_))
    }

    /// A person is asked for certain.
    pub(super) fn asked(&self) -> bool {
        matches!(self, Self::Waiting | Self::Unanswered)
    }
}

/// How an ordinary command is run again where it can ask.
pub(in crate::exec) struct Rerun {
    pub(in crate::exec) task_id: String,
    pub(in crate::exec) start: Box<dyn Fn() -> futures::future::BoxFuture<'static, Result<(), String>> + Send + Sync>,
}

/// The pseudo-terminal of an interactive command.
pub(super) struct PtyJob {
    text: Arc<PtyText>,
    /// Until when the command's deadlines stand still for the person asked now.
    asking: watch::Sender<Option<Instant>>,
    /// The question they last stood still for and what is left of its time: one asked again goes on with that.
    left: Mutex<(String, Duration)>,
}

impl PtyJob {
    /// The deadlines stand still for `question`, for [`ANSWER_WAIT`] at the most; `false` when that was used up before.
    fn hold(&self, question: &str) -> bool {
        let mut last = lock(&self.left);
        if last.0 != question {
            *last = (question.to_owned(), ANSWER_WAIT);
        }
        self.asking.send_replace(Some(Instant::now() + last.1));
        !last.1.is_zero()
    }

    /// The question ended; with a person's reply (`replied`) the next one has its whole time, whatever it asks.
    fn release(&self, replied: bool) {
        let mut last = lock(&self.left);
        if let Some(until) = self.asking.send_replace(None) {
            last.1 = until.saturating_duration_since(Instant::now());
        }
        if replied {
            last.0.clear();
        }
    }
}

struct Open {
    prompt: ShellPrompt,
    /// What stood there when it was asked: the screen's revision, or the bytes an ordinary command had written.
    seen: u64,
    /// [`LastLine::writes`] then.
    writes: u64,
}

#[derive(Default)]
struct Book {
    /// In the order they were asked.
    open: Vec<Open>,
    ended: VecDeque<EndedPrompt>,
    asked: u64,
}

/// The open prompts of a runtime, one a command at the most.
#[derive(Default)]
pub(super) struct PromptBook {
    book: Mutex<Book>,
    changed: watch::Sender<u64>,
}

impl Book {
    fn close(&mut self, at: usize, end: PromptEnd, by: Option<&str>) -> EndedPrompt {
        let prompt = self.open.remove(at).prompt;
        let ended = EndedPrompt { id: prompt.id, owner: prompt.owner, end, by: by.map(str::to_owned) };
        self.ended.push_back(ended.clone());
        if self.ended.len() > ENDED_KEPT {
            self.ended.pop_front();
        }
        ended
    }
}

/// How far the look at an interactive command's last line came.
#[derive(Default)]
struct Look {
    revision: u64,
    used: Option<(Instant, Option<TreeUse>)>,
    pause: Duration,
    /// When the terminal was last found not to be read.
    unread: Option<Instant>,
    /// A person was asked, and whether the terminal hid what is typed then.
    asked: Option<bool>,
}

/// Fills `slot` for a command in a pseudo-terminal: what its process's output goes through.
pub(super) fn open_pty(slot: &PtySlot) -> Box<dyn OutputFilter> {
    slot.get_or_init(|| PtyJob { text: PtyText::new(), asking: watch::channel(None).0, left: Mutex::default() }).text.filter()
}

/// Ends an interactive `job` at its run limit, the time a person is asked not counted. The process manager's own limit does not
/// stand still.
pub(super) fn limit_interactive(job: &Arc<Job>, processes: &Arc<dyn ProcessManager>) {
    if job.pty.get().is_none() || job.time_limit_ms == 0 {
        return;
    }
    let (job, processes) = (job.clone(), processes.clone());
    mixdog_rt::spawn("shell-interactive-limit", TaskClass::Work, async move {
        tokio::select! {
            () = job.settled() => {}
            () = job.unasked(Duration::from_millis(job.time_limit_ms)) => {
                {
                    let mut state = job.state();
                    if state.input.as_ref().is_some_and(InputNote::asked) {
                        state.input = Some(InputNote::NeverAnswered);
                    }
                }
                let _ = processes.arm_time_limit(&job.handle, Duration::ZERO);
            }
        }
    });
}

impl Job {
    pub(in crate::exec) fn interactive(&self) -> bool {
        self.pty.get().is_some()
    }

    pub(in crate::exec) fn input_note(&self) -> Option<InputNote> {
        self.state().input.clone()
    }

    /// Sleeps for `limit`, the time the deadlines stand still for a person not counted.
    pub(in crate::exec) async fn unasked(&self, limit: Duration) {
        let Some(pty) = self.pty.get() else { return mixdog_rt::time::sleep(limit).await };
        let mut asking = pty.asking.subscribe();
        let mut left = limit;
        // The sender lives in `self`: a change always comes before its end.
        loop {
            let from = Instant::now();
            let until = *asking.borrow_and_update();
            if let Some(until) = until.filter(|until| *until > from) {
                tokio::select! {
                    () = mixdog_rt::time::sleep_until(until) => {}
                    _ = asking.changed() => {}
                }
                continue;
            }
            tokio::select! {
                () = mixdog_rt::time::sleep(left) => return,
                _ = asking.changed() => left = left.saturating_sub(from.elapsed()),
            }
        }
    }

    pub(in crate::exec) fn offer_rerun(&self, rerun: Rerun) {
        let _ = self.rerun.set(Arc::new(rerun));
    }
}

impl ExecRuntime {
    /// The prompts open now, and the one that ended last.
    pub fn prompts(&self) -> (Vec<ShellPrompt>, Option<EndedPrompt>) {
        let book = lock(&self.prompts.book);
        (book.open.iter().map(|open| open.prompt.clone()).collect(), book.ended.back().cloned())
    }

    /// Wakes whenever a prompt opens or ends.
    pub fn prompt_updates(&self) -> watch::Receiver<u64> {
        self.prompts.changed.subscribe()
    }

    fn prompts_changed(&self) {
        self.prompts.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Asks a person what `line` asks; `hidden`: the terminal shows nothing of what is typed, so it asks for a secret whatever it
    /// says. What a person answered or closed is not asked again while nothing was written since, unless it asks more surely now.
    fn ask(&self, job: &Job, line: LastLine, certainty: PromptCertainty, interactive: bool, hidden: bool) {
        let now = self.now_ms();
        {
            let mut book = lock(&self.prompts.book);
            if let Some(open) = book.open.iter_mut().find(|open| open.prompt.task_id == job.id) {
                if !hidden || open.seen != line.revision {
                    return;
                }
                job.asks_in_private(&mut open.prompt);
            } else {
                {
                    let state = job.state();
                    // Its end, once marked, withdraws what is open; output after the look did the same for an ordinary command.
                    if state.finished
                        || (!interactive && state.written() != line.revision)
                        || state.dealt_with.is_some_and(|(writes, before)| writes == line.writes && before >= certainty)
                    {
                        return;
                    }
                }
                book.asked += 1;
                let mut prompt = ShellPrompt {
                    id: format!("{}:{}", job.id, book.asked),
                    task_id: job.id.clone(),
                    owner: job.owner.clone(),
                    description: job.shown_description(),
                    command: shown_command(job),
                    cwd: job.cwd.clone(),
                    question: shown_question(&line.text),
                    reply: line.reply,
                    kind: PromptKind::of(&line.text),
                    certainty,
                    interactive,
                    can_rerun: !interactive && job.rerun.get().is_some(),
                    asked_ms: now,
                };
                if hidden {
                    job.asks_in_private(&mut prompt);
                } else {
                    job.stand_still(&prompt);
                }
                book.open.push(Open { prompt, seen: line.revision, writes: line.writes });
            }
        }
        self.prompts_changed();
    }

    /// When the deadlines of `job` stop standing still for its question; once they have, the model is told that it has no answer yet.
    fn wait_for_answer(&self, job: &Arc<Job>) -> Option<Duration> {
        let until = (*job.pty.get()?.asking.borrow())?;
        let left = until.saturating_duration_since(Instant::now());
        if !left.is_zero() {
            return Some(left);
        }
        {
            let mut state = job.state();
            if state.input != Some(InputNote::Waiting) {
                return None;
            }
            state.input = Some(InputNote::Unanswered);
        }
        self.tell_unanswered(job);
        None
    }

    /// The prompt of `job` ends without a person's reply unless the command still stands at `seen`.
    fn end_prompt(&self, job: &Job, seen: Option<u64>) {
        {
            let mut book = lock(&self.prompts.book);
            let Some(at) = book.open.iter().position(|open| open.prompt.task_id == job.id && seen != Some(open.seen)) else { return };
            book.close(at, PromptEnd::Withdrawn, None);
            job.no_longer_asks(None, false);
        }
        self.prompts_changed();
    }

    /// `job` wrote or ended: what it asked is no longer waited for.
    pub(super) fn withdraw_prompt(&self, job: &Job) {
        self.end_prompt(job, None);
    }

    /// An ordinary background command found waiting at its last line.
    pub(super) fn ask_of_ordinary(&self, job: &Job, now: u64) {
        let line = {
            let mut state = job.state();
            state.waiting_prompt(now).map(|text| LastLine { revision: state.written(), writes: state.written(), text, open: true, reply: None })
        };
        if let Some(line) = line {
            self.ask(job, line, PromptCertainty::Asked, false, false);
        }
    }

    /// A person's reply to prompt `id`, from the device `by`. The first one for a prompt that still stands takes it.
    pub async fn reply_to_prompt(&self, processes: &Arc<dyn ProcessManager>, id: &str, reply: PromptReply, by: &str) -> Result<PromptOutcome, PromptRefusal> {
        let (mut typed, mut again) = (None, None);
        let (job, ended, unanswered) = {
            let mut book = lock(&self.prompts.book);
            let Some(at) = book.open.iter().position(|open| open.prompt.id == id) else {
                return Ok(book.ended.iter().find(|ended| ended.id == id).cloned().map_or(PromptOutcome::Gone, PromptOutcome::Ended));
            };
            let Some(job) = self.get_by_id(&book.open[at].prompt.task_id) else { return Ok(PromptOutcome::Gone) };
            let open = &book.open[at];
            let (end, note) = match reply {
                PromptReply::Dismiss => (PromptEnd::Dismissed, None),
                PromptReply::Stop => (PromptEnd::Stopped, Some(InputNote::Stopped)),
                PromptReply::RunInteractively => {
                    let Some(rerun) = job.rerun.get().filter(|_| open.prompt.can_rerun) else { return Err(PromptRefusal::NotOffered) };
                    again = Some(rerun.clone());
                    (PromptEnd::RunAgain, Some(InputNote::RunAgain(rerun.task_id.clone())))
                }
                PromptReply::Text(_) | PromptReply::Secret(_) if !open.prompt.interactive => return Err(PromptRefusal::NotOffered),
                PromptReply::Text(_) if open.prompt.kind.secret() => return Err(PromptRefusal::SecretOnly),
                PromptReply::Text(ref answer) | PromptReply::Secret(ref answer) => {
                    if answer.0.chars().any(char::is_control) || mixdog_js::utf16_len(&answer.0) > LONGEST_ANSWER {
                        return Err(PromptRefusal::BadAnswer);
                    }
                    let input = processes.pty_input(&job.handle);
                    let secret = matches!(reply, PromptReply::Secret(_)).then_some(answer.0.as_str());
                    // The terminal began to hide what is typed after the question was shown.
                    if secret.is_none() && input.is_some_and(|input| input.hidden) {
                        job.asks_in_private(&mut book.open[at].prompt);
                        drop(book);
                        self.prompts_changed();
                        return Err(PromptRefusal::SecretOnly);
                    }
                    if job.pty.get().is_some_and(|pty| pty.text.answer_at(open.seen, secret)) {
                        let enter = if takes_enter(input, &open.prompt.question, &answer.0) { "\r" } else { "" };
                        typed = Some(format!("{}{enter}", answer.0).into_bytes());
                        (PromptEnd::Answered, Some(InputNote::Answered))
                    } else {
                        (PromptEnd::Withdrawn, None)
                    }
                }
            };
            if matches!(end, PromptEnd::Answered | PromptEnd::Dismissed) {
                let open = &book.open[at];
                job.state().dealt_with = Some((open.writes, open.prompt.certainty));
            }
            let ended = book.close(at, end, (end != PromptEnd::Withdrawn).then_some(by));
            let unanswered = job.no_longer_asks(note, end != PromptEnd::Withdrawn) == Some(InputNote::Unanswered);
            (job, ended, unanswered)
        };
        self.prompts_changed();
        if ended.end == PromptEnd::Withdrawn {
            return Ok(PromptOutcome::Ended(ended));
        }
        if let Some(typed) = typed {
            // A program that ended meanwhile takes no answer; its end is told by itself.
            let _ = processes.write_stdin_whole(&job.handle, typed).await;
        }
        if matches!(ended.end, PromptEnd::Stopped | PromptEnd::RunAgain) {
            // A kill of a process that just exited is not an error.
            let _ = processes.kill(&job.handle);
        }
        if unanswered {
            // The notice that nobody answered, if it still waits to be read.
            self.withdraw_job_check_in(&job).await;
        }
        if let Some(rerun) = again {
            self.run_again(job, rerun);
        }
        Ok(PromptOutcome::Accepted)
    }

    /// Starts `job`'s command again once its process is gone; its owner is told when that fails.
    fn run_again(&self, job: Arc<Job>, rerun: Arc<Rerun>) {
        let (notifier, settled) = (self.config.notifier.clone(), self.kill_verify());
        mixdog_rt::spawn("shell-run-again", TaskClass::Work, async move {
            let started = match mixdog_rt::time::timeout(settled, job.settled()).await {
                Ok(()) => (rerun.start)().await,
                Err(_) => Err("the first run could not be ended".to_owned()),
            };
            if let (Err(error), Some(notifier)) = (started, notifier) {
                let text = format!(
                    "<task-notification>\n<task-id>{}</task-id>\n<status>failed</status>\n<error>{}</error>\n</task-notification>",
                    rerun.task_id,
                    escape_field(&format!("the command was not run again: {error}"))
                );
                notifier.finished(&job.owner, "shell", &rerun.task_id, "failed", text).await;
            }
        });
    }

    /// Fills an interactive `job` from its screen, asking a person when it waits, until its process ends.
    pub(super) async fn collect_pty(
        &self,
        job: &Arc<Job>,
        mut source: Box<dyn EventSource<ProcessEvent>>,
        logs: &spill::LogWriter,
        processes: &Arc<dyn ProcessManager>,
    ) -> Option<ProcessExit> {
        let text = job.pty.get()?.text.clone();
        let mut look = Look::default();
        let mut wake: Option<Duration> = None;
        let mut exit = None;
        while exit.is_none() {
            let again = async {
                match wake {
                    Some(after) => mixdog_rt::time::sleep(after).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                event = source.next() => match event {
                    Some(ProcessEvent::Output { .. }) => {}
                    Some(ProcessEvent::Exited { exit: exited, .. }) => exit = Some(exited),
                    None => break,
                },
                () = text.changed() => {}
                () = again => {}
            }
            let ended = exit.is_some() || text.ended();
            let (mut lines, unsettled) = text.take(ended);
            if let Some(code) = ended.then(|| take_last_exit_code(&mut lines)).flatten() {
                job.state().last_exit_code = Some(code);
            }
            if !lines.is_empty() {
                let bytes = lines.into_bytes();
                let over = job.state().take_output(0, &bytes, self.now_ms(), OUTPUT_DISK_CAP);
                job.notify_output_changed();
                if over {
                    let _ = processes.kill(&job.handle);
                }
                logs.push(0, bytes).await;
            }
            if exit.is_none() {
                let next = self.look_at_screen(job, &text, &mut look, processes).await;
                wake = [next, self.wait_for_answer(job), unsettled.then_some(SETTLING)].into_iter().flatten().min();
            }
        }
        exit
    }

    /// One look at an interactive command's last line: when to look again without output.
    async fn look_at_screen(&self, job: &Arc<Job>, text: &PtyText, look: &mut Look, processes: &Arc<dyn ProcessManager>) -> Option<Duration> {
        let revision = text.revision();
        if look.revision != revision {
            *look = Look { revision, pause: LOOK, ..Look::default() };
            self.end_prompt(job, Some(revision));
        }
        let input = processes.pty_input(&job.handle);
        let hidden = input.is_some_and(|input| input.hidden);
        let again = input.map(|_| LOOK_AT_INPUT);
        let Some((line, quiet)) = text.last_line().filter(|(line, _)| line.revision == revision) else { return again };
        // Of a line that stands as it was asked, only the hiding is new.
        if look.asked.is_some_and(|before| before || !hidden) {
            return again;
        }
        let sign = if hidden { Some(PromptCertainty::Asked) } else { prompt::certainty(&shown_question(&line.text), line.open) };
        let needed = match sign {
            Some(PromptCertainty::Asked) if TELLS_READS => LOOK,
            Some(PromptCertainty::Asked) => QUIET,
            None if !TELLS_READS => return again,
            Some(PromptCertainty::Maybe) | None => Duration::from_millis(prompt::PROMPT_QUIET_MS),
        };
        let sooner = |pause: Duration| Some(again.map_or(pause, |again| again.min(pause)));
        if quiet < needed {
            return sooner(needed - quiet);
        }
        let read = match sign {
            Some(PromptCertainty::Asked) => TELLS_READS && self.terminal_is_read(job, processes).await,
            Some(PromptCertainty::Maybe) => false,
            None => {
                if look.unread.is_some_and(|at| at.elapsed() < LOOK_LONGEST) {
                    return again;
                }
                if !self.terminal_is_read(job, processes).await {
                    look.unread = Some(Instant::now());
                    return again;
                }
                false
            }
        };
        // A prompt that already stands was found idle.
        if !read && look.asked.is_none() {
            if quiet < QUIET {
                return sooner(QUIET - quiet);
            }
            if let Some(pause) = self.still_works(job, look).await {
                return sooner(pause);
            }
        }
        look.asked = Some(hidden);
        self.ask(job, line, sign.unwrap_or(PromptCertainty::Maybe), true, hidden);
        again
    }

    /// Whether a program blocks reading `job`'s terminal: it waits for input, whatever its last line says.
    async fn terminal_is_read(&self, job: &Job, processes: &Arc<dyn ProcessManager>) -> bool {
        let (processes, handle) = (processes.clone(), job.handle.clone());
        match self.config.lanes.maintenance.submit(&CancellationToken::new(), move |_| processes.pty_is_read(&handle)) {
            Ok(reading) => reading.await.unwrap_or(false),
            Err(_) => false,
        }
    }

    /// When to look again at a command that worked since the last look; `None` once it was idle.
    async fn still_works(&self, job: &Arc<Job>, look: &mut Look) -> Option<Duration> {
        let used = self.read_activity(std::slice::from_ref(job)).await.pop().flatten();
        let now = Instant::now();
        let before = look.used.replace((now, used));
        let idle = before.is_some_and(|(at, before)| match (used, before) {
            (Some(used), Some(before)) => !used.worked_since(before, now.saturating_duration_since(at).as_millis().max(1) as u64),
            // What it uses cannot be told: its silence decides.
            _ => true,
        });
        let pause = look.pause;
        if !idle && before.is_some() {
            look.pause = (pause * 2).min(LOOK_LONGEST);
        }
        (!idle).then_some(pause)
    }
}

impl Job {
    /// Its terminal hides what is typed for `prompt`: it asks for certain, and for a secret.
    fn asks_in_private(&self, prompt: &mut ShellPrompt) {
        if !prompt.kind.secret() {
            prompt.kind = PromptKind::Password;
        }
        prompt.certainty = PromptCertainty::Asked;
        self.stand_still(prompt);
    }

    /// What the model reads while `prompt` stands, and the deadlines' halt for one that asks for certain. One that asked for certain
    /// before goes on as it was.
    fn stand_still(&self, prompt: &ShellPrompt) {
        let Some(pty) = self.pty.get() else { return };
        let mut state = self.state();
        if prompt.certainty == PromptCertainty::Maybe {
            state.input = Some(InputNote::MayWait);
        } else if !state.input.as_ref().is_some_and(InputNote::asked) {
            state.input = Some(if pty.hold(&prompt.question) { InputNote::Waiting } else { InputNote::Unanswered });
        }
    }

    /// The person is asked no more: what the model reads of it (`note`), and what it read before. `replied`: the person ended it.
    fn no_longer_asks(&self, note: Option<InputNote>, replied: bool) -> Option<InputNote> {
        let mut state = self.state();
        let before = state.input.clone();
        if note.is_some() || before.as_ref().is_some_and(|before| before.asked() || *before == InputNote::MayWait) {
            state.input = note;
        }
        if let Some(pty) = self.pty.get() {
            pty.release(replied);
        }
        before
    }
}

/// Cuts the line the script's own frame closes with from the end of `output`: the code it tells.
fn take_last_exit_code(output: &mut String) -> Option<i32> {
    let at = output.rfind(POWERSHELL_LAST_EXIT_MARKER_PREFIX)?;
    let (rest, code) = extract_powershell_last_exit_code(&output[at..]);
    if code.is_some() && rest.is_empty() {
        output.truncate(at);
        return code;
    }
    None
}

/// The command of `job` as a person is shown it; a cut is told.
fn shown_command(job: &Job) -> String {
    let command = job.written_command();
    let shown = mixdog_js::slice_utf16(&command, SHOWN_COMMAND);
    if shown.len() < command.len() { format!("{shown}…") } else { shown }
}

/// The end of a last line that a person is shown as the question, and that it is judged by.
fn shown_question(line: &str) -> String {
    line.chars().skip(line.chars().count().saturating_sub(prompt::LONGEST_PROMPT)).collect()
}

/// Whether Enter goes behind `answer` to a program with this `input`; an empty answer is the key itself. A pseudo-console does not
/// tell its mode: there only `choice`'s own list is known to be read as one key.
fn takes_enter(input: Option<PtyInput>, question: &str, answer: &str) -> bool {
    answer.is_empty() || input.map_or_else(|| !ONE_KEY.is_match(question), |input| !input.single_keys)
}

/// The pseudo-terminal, its prompts' switches and the way to run again that a [`Job`] keeps.
pub(super) type PtySlot = OnceLock<PtyJob>;
pub(super) type RerunSlot = OnceLock<Arc<Rerun>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_told_by_what_it_asks_for() {
        for (line, kind) in [
            ("Overwrite? [y/n]", PromptKind::YesNo),
            ("보관함으로 옮길까요? [Y/n]", PromptKind::YesNo),
            ("Reset the password? (yes/no):", PromptKind::YesNo),
            ("Overwrite? (Yes/No/All):", PromptKind::Text),
            ("Press any key to continue . . .", PromptKind::Key),
            ("관리자 비밀번호:", PromptKind::Password),
            ("Enter passphrase for key 'id':", PromptKind::Password),
            ("GitHub token:", PromptKind::Password),
            ("One-time password:", PromptKind::Code),
            ("인증 코드 6자리:", PromptKind::Code),
            ("Enter the 6-digit code:", PromptKind::Code),
            ("Code (6 digits):", PromptKind::Code),
            ("Country code:", PromptKind::Text),
            ("Project name:", PromptKind::Text),
        ] {
            assert_eq!(PromptKind::of(line), kind, "{line}");
        }
    }

    #[test]
    fn a_typed_answer_never_prints() {
        let printed = format!("{:?} {:?}", PromptReply::Secret(TypedSecret("hunter2".into())), PromptReply::Text(TypedSecret("hunter2".into())));
        assert!(!printed.contains("hunter2"), "{printed}");
    }
}
