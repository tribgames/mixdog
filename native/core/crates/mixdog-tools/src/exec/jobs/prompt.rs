//! A background shell that waits for an answer nobody can type: its last output line is a prompt, it wrote nothing since and
//! its processes are idle. Its owner is told once per prompt, as a check-in ([`super::checkin`]).
//!
//! Only on Windows: a background shell's standard input is empty or closed on every system, so a prompt that reads it ends at
//! once, but a Windows program can also read keys from the hidden console it runs in (`choice`, `ReadKey`, `getch`) and waits
//! there for ever. On Linux and macOS the shell leads a session without a terminal, so there is nothing else to read from.

use std::ops::ControlFlow;

use super::ask::PromptCertainty;
use super::ask::PromptKind;
use super::*;

/// How long nothing was written after a prompt before it counts as waiting.
pub(super) const PROMPT_QUIET_MS: u64 = 30_000;
/// How often the last lines are looked at, and the time over which the processes must have been idle.
pub(super) const PROMPT_LOOK_MS: u64 = 15_000;
/// The end of a stream its last line is taken from, and the longest line taken for a prompt.
const TAIL_BYTES: usize = 2 * 1024;
pub(super) const LONGEST_PROMPT: usize = 300;

/// A line that ends with `(y/n)`, `[Y/n]`, `(yes/no/all)` or `[Y,N]`.
static CHOICE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[\[(]\s*y(?:es)?\s*[/,|]\s*no?\b[^\])]*[\])]\s*[?:>]*$").expect("static pattern"));
/// A question, or a request for a value.
static ASKED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)[?？]\s*[:>›]?$|\b(?:password|passphrase|passcode|user ?name|login|pin)\b[^:]{0,80}:$|\b(?:enter|type|input|choose|select|specify)\b.*[:>]$",
    )
    .expect("static pattern")
});
/// What the last line of a command that was said to ask may ask for, before the sign a value is typed behind. A log uses the same
/// words, so an ordinary command is not judged by them.
static VALUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:code|user ?name|login|enter|type|input|choose|select|specify)\b|입력|선택|入力|選択|输入|选择|輸入|選擇").expect("static pattern")
});
/// A question with what an empty answer stands for behind it: `Ok to proceed? (y)`.
static WITH_DEFAULT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[?？]\s*[\[(][^\])]*[\])]\s*[:>›]?$").expect("static pattern"));
/// A question drawn behind its mark, with a default or a hint at its end: `? Project name: (app)`.
static MARKED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[?？]\s").expect("static pattern"));

/// What was seen of a job's last line.
#[derive(Default)]
pub(super) struct PromptLook {
    /// The bytes the job had written when its last line was found to be no prompt, or was told: not looked at again.
    settled: Option<u64>,
    /// A prompt found with that many bytes written, and what the processes used then.
    seen: Option<(u64, u64, TreeUse)>,
}

/// Whether the last line of an ordinary command reads as a prompt.
fn asks(line: &str) -> bool {
    line.chars().count() <= LONGEST_PROMPT && (CHOICE.is_match(line) || ASKED.is_match(line) || ask::ANY_KEY.is_match(line))
}

/// How surely a command that was said to ask does so with `line`, the end of its last line; `open`: the line has no end yet. `None`
/// where nothing in it asks: a command that only writes, or is silent, waits for nobody.
pub(super) fn certainty(line: &str, open: bool) -> Option<PromptCertainty> {
    let behind = line.ends_with([':', '：', '>', '›', '»']);
    if asks(line) || WITH_DEFAULT.is_match(line) || (behind && (PromptKind::of(line) != PromptKind::Text || VALUE.is_match(line))) {
        return Some(if open { PromptCertainty::Asked } else { PromptCertainty::Maybe });
    }
    if open && MARKED.is_match(line) {
        return Some(PromptCertainty::Asked);
    }
    (open && behind).then_some(PromptCertainty::Maybe)
}

/// The prompt `text` ends with: a last line without an end, behind which the cursor stands. A finished line is a log's, whatever
/// it says: a program that waits for an answer reads it behind its question.
fn prompt_line(text: &str) -> Option<String> {
    let line = mixdog_js::js_trim(text.rsplit(['\n', '\r']).next()?);
    asks(line).then(|| line.to_owned())
}

impl JobState {
    pub(super) fn written(&self) -> u64 {
        self.stdout.end() + self.stderr.end()
    }

    /// The prompt the output ends with, once nothing followed it for a while.
    pub(super) fn waiting_prompt(&mut self, now: u64) -> Option<String> {
        let written = self.written();
        if self.finished || self.prompt.settled == Some(written) || self.last_output_ms.is_none_or(|at| now.saturating_sub(at) < PROMPT_QUIET_MS) {
            return None;
        }
        let stream = if self.last_stream == 1 { &self.stderr } else { &self.stdout };
        let bytes = stream.bytes();
        let line = prompt_line(&strip_ansi(&decode_shell_bytes(&bytes[bytes.len().saturating_sub(TAIL_BYTES)..], stream.oem)));
        if line.is_none() {
            self.prompt = PromptLook { settled: Some(written), seen: None };
        }
        line
    }

    /// Whether the processes were idle from the last look at this prompt to now, when they had used `used`.
    fn idle_at_prompt(&mut self, now: u64, used: TreeUse) -> bool {
        let written = self.written();
        let before = self.prompt.seen.replace((written, now, used));
        before.is_some_and(|(at_bytes, at, before)| at_bytes == written && now > at && !used.worked_since(before, now - at))
    }
}

impl ExecRuntime {
    /// One look at the last lines of `owner`'s background shells, telling it of one that waits for an answer; `false` once
    /// none runs.
    pub async fn look_for_prompt(&self, owner: &ThreadId) -> bool {
        let shells = self.background_shells(owner);
        let now = self.now_ms();
        let waiting: Vec<Arc<Job>> = shells.iter().filter(|job| job.state().waiting_prompt(now).is_some()).cloned().collect();
        if waiting.is_empty() {
            return !shells.is_empty();
        }
        let used = self.read_activity(&waiting).await;
        for (job, used) in waiting.iter().zip(used) {
            if !used.is_some_and(|used| job.state().idle_at_prompt(now, used)) {
                continue;
            }
            self.ask_of_ordinary(job, now);
            let _gate = self.check_in_gate.lock().await;
            if let Some((task_id, notification)) = self.prompt_pass(job) {
                self.deliver_check_in(job, &task_id, notification).await;
                break;
            }
        }
        !shells.is_empty()
    }

    /// The notice of `job`'s prompt with its execution id; `None` while an earlier check-in may still wait in the owner's queue
    /// (a later look tells it), or when the job went on.
    fn prompt_pass(&self, job: &Job) -> Option<(String, String)> {
        let now = self.now_ms();
        let mut owners = lock(&self.check_ins);
        let entry = owners.get_mut(&job.owner)?;
        if self.check_in_waits(&job.owner, entry) {
            return None;
        }
        let (line, silent_ms, task_id) = {
            let mut state = job.state();
            let line = state.waiting_prompt(now)?;
            state.prompt = PromptLook { settled: Some(state.written()), seen: None };
            (line, job.silent_ms(&state, now), entry.told(job, &mut state, now))
        };
        Some((task_id, job.prompt_notification(silent_ms, &line)))
    }

    /// Tells the owner of a background `job`, once an earlier check-in left its queue, that nobody has answered its question. A call
    /// that still holds the command says it in its own result.
    pub(super) fn tell_unanswered(&self, job: &Arc<Job>) {
        let (weak, job) = (self.weak.clone(), job.clone());
        mixdog_rt::spawn("shell-unanswered", TaskClass::Work, async move {
            while let Some(runtime) = weak.upgrade() {
                {
                    let _gate = runtime.check_in_gate.lock().await;
                    if let ControlFlow::Break(told) = runtime.unanswered_pass(&job) {
                        if let Some((task_id, notification)) = told {
                            runtime.deliver_check_in(&job, &task_id, notification).await;
                        }
                        return;
                    }
                }
                drop(runtime);
                mixdog_rt::time::sleep(Duration::from_millis(PROMPT_LOOK_MS)).await;
            }
        });
    }

    /// The notice that `job`'s question has no answer yet, with its execution id; `Break(None)` when there is nothing to tell any
    /// more, `Continue` while an earlier check-in may still wait in the owner's queue.
    fn unanswered_pass(&self, job: &Job) -> ControlFlow<Option<(String, String)>> {
        let now = self.now_ms();
        let mut owners = lock(&self.check_ins);
        let Some(entry) = owners.get_mut(&job.owner) else { return ControlFlow::Break(None) };
        let waits = self.check_in_waits(&job.owner, entry);
        let mut state = job.state();
        if state.finished || state.promoted_ms.is_none() || state.input != Some(InputNote::Unanswered) {
            return ControlFlow::Break(None);
        }
        if waits {
            return ControlFlow::Continue(());
        }
        let (silent_ms, task_id) = (job.quiet_ms(&state, now), entry.told(job, &mut state, now));
        drop(state);
        ControlFlow::Break(Some((task_id, job.unanswered_notification(silent_ms))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_is_told_from_a_log_line() {
        for prompt in [
            "Proceed [Y,N]?",
            "building\nOverwrite existing file? ",
            "Continue? (y/N) ",
            "Overwrite C:\\a.txt? (Yes/No/All): ",
            "Press any key to continue . . . ",
            "Password: ",
            "Enter passphrase for key 'id': ",
            "Enter a name: ",
            "50%\r덮어쓸까요? ",
        ] {
            assert!(prompt_line(prompt).is_some(), "{prompt:?}");
        }
        for log in [
            "",
            "\n",
            "Server listening on http://localhost:3000\n",
            "  press h + enter to show help\n",
            "Press Enter to trigger a test run.\n",
            "Press any key to continue . . . \r\n",
            "Continue? (y/N)\n",
            "answers (y/n) with y",
            "Ready to deploy?\n ",
            "Ready to deploy?\r\n",
            "Downloading: ",
            "Name: ",
            "Did you forget to set PORT?\n",
            "Continue? (y/N) y\nworking",
            "Password: accepted\n",
            "test a::b ... ",
        ] {
            assert_eq!(prompt_line(log), None, "{log:?}");
        }
        assert_eq!(prompt_line("50%\rProceed? ").as_deref(), Some("Proceed?"));
    }

    #[test]
    fn only_a_sign_of_a_request_asks_a_person() {
        use PromptCertainty::Asked;
        use PromptCertainty::Maybe;
        for (line, open, ended) in [
            ("Password:", Some(Asked), Some(Maybe)),
            ("Username for 'https://github.com':", Some(Asked), Some(Maybe)),
            ("행사 이름을 입력하세요:", Some(Asked), Some(Maybe)),
            ("Ok to proceed? (y)", Some(Asked), Some(Maybe)),
            ("? Project name: (app)", Some(Asked), None),
            ("Name:", Some(Maybe), None),
            ("sftp>", Some(Maybe), None),
            ("Preparing: 100.0%", None, None),
            ("[=====>    ] 45%", None, None),
            ("⠋ Installing 3 of 10", None, None),
            ("Type the name of the site", None, None),
        ] {
            assert_eq!((certainty(line, true), certainty(line, false)), (open, ended), "{line}");
        }
    }
}
