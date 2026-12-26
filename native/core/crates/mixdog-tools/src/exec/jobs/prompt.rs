//! A background shell that waits for an answer nobody can type: its last output line is a prompt, it wrote nothing since and
//! its processes are idle. Its owner is told once per prompt, as a check-in ([`super::checkin`]).
//!
//! Only on Windows: a background shell's standard input is empty or closed on every system, so a prompt that reads it ends at
//! once, but a Windows program can also read keys from the hidden console it runs in (`choice`, `ReadKey`, `getch`) and waits
//! there for ever. On Linux and macOS the shell leads a session without a terminal, so there is nothing else to read from.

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

/// What was seen of a job's last line.
#[derive(Default)]
pub(super) struct PromptLook {
    /// The bytes the job had written when its last line was found to be no prompt, or was told: not looked at again.
    settled: Option<u64>,
    /// A prompt found with that many bytes written, and what the processes used then.
    seen: Option<(u64, u64, TreeUse)>,
}

/// Whether `line` reads as a prompt. A bare colon or arrow at its end is one of an `interactive` command alone, which was said to
/// ask; a log ends lines so too.
pub(super) fn asks(line: &str, interactive: bool) -> bool {
    line.chars().count() <= LONGEST_PROMPT
        && (CHOICE.is_match(line) || ASKED.is_match(line) || ask::ANY_KEY.is_match(line) || (interactive && line.ends_with([':', '：', '>', '›', '»'])))
}

/// The prompt `text` ends with: a last line without an end, behind which the cursor stands. A finished line is a log's, whatever
/// it says: a program that waits for an answer reads it behind its question.
fn prompt_line(text: &str) -> Option<String> {
    let line = mixdog_js::js_trim(text.rsplit(['\n', '\r']).next()?);
    asks(line, false).then(|| line.to_owned())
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
}

#[cfg(test)]
mod tests {
    use super::asks;
    use super::prompt_line;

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
        assert!(asks("Name:", true) && !asks("Name:", false) && !asks("Downloading 10%", true));
    }
}
