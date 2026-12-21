//! The rows a chain is read from, over a scripted log: what each update reads, and what a compaction, an amend and a rewind
//! leave of them.

use std::sync::atomic::{AtomicU64, Ordering};

use mixdog_store::sqlite::rewind::MessageSpan;
use serde_json::{Value, json};

use super::chain::Outcome;
use super::rows::{ChainRows, LogRead, PAGE, StoredMessage, UnsavedMessage};

/// A session's log: each model message at its ordinal, with the ordinal of the record that last changed it.
pub(super) struct Log {
    rev: u64,
    next: u64,
    rows: Vec<(u64, u64, Value)>,
}

/// Log revisions no two logs share: rows read of one are never taken for another's.
static REVISIONS: AtomicU64 = AtomicU64::new(1);

impl Log {
    pub(super) fn of(messages: &[Value]) -> Self {
        let mut log = Self { rev: REVISIONS.fetch_add(1, Ordering::SeqCst), next: 0, rows: Vec::new() };
        log.append(messages);
        log
    }

    fn append(&mut self, messages: &[Value]) {
        for message in messages {
            self.rows.push((self.next, self.next, message.clone()));
            self.next += 1;
        }
    }

    fn amend(&mut self, ordinal: u64, message: Value) {
        let row = self.rows.iter_mut().find(|(at, ..)| *at == ordinal).expect("a row of the log");
        (row.1, row.2) = (self.next, message);
        self.next += 1;
    }

    fn rewind(&mut self, to: u64) {
        self.rows.retain(|(at, ..)| *at < to);
        self.rev = REVISIONS.fetch_add(1, Ordering::SeqCst);
        self.next += 1;
    }

    fn read(&self, span: MessageSpan) -> LogRead {
        let row = |(ordinal, _, message): &(u64, u64, Value)| StoredMessage { ordinal: *ordinal, iid: format!("row{ordinal}"), message: message.clone() };
        let rows = match span {
            MessageSpan::Below { before, limit } => self.rows.iter().rev().filter(|(at, ..)| *at < before).take(limit).map(row).collect(),
            MessageSpan::Since(from) => self.rows.iter().filter(|(_, changed, _)| *changed >= from).map(row).collect(),
        };
        LogRead { history_rev: self.rev, tail_ordinal: self.next, rows }
    }

    /// Brings `rows` up to date; how many messages each read took.
    pub(super) fn update(&self, rows: &mut ChainRows) -> Vec<usize> {
        self.update_over(rows, Vec::new())
    }

    fn update_over(&self, rows: &mut ChainRows, unsaved: Vec<UnsavedMessage>) -> Vec<usize> {
        let (mut taken, mut wanted) = (Vec::new(), Some(rows.begin(unsaved)));
        while let Some(span) = wanted {
            let read = self.read(span);
            taken.push(read.rows.len());
            wanted = rows.take(span, read);
        }
        taken
    }
}

fn prompt(id: &str) -> Value {
    json!({"role": "user", "content": "do it", "meta": {"transcript": {"checkpointId": format!("item-{id}"), "clientSubmissionId": id}}})
}

/// The row that ends a turn answering `text`.
pub(super) fn answer(text: &str) -> Value {
    json!({"role": "assistant", "content": text, "meta": {"transcript": {"at": 50, "completion": {"status": "done"}}}})
}

/// The result row of shell call `call` whose job `job` went to the background.
pub(super) fn background_result(call: &str, job: &str) -> Value {
    json!({"role": "tool", "content": "started in the background", "toolCallId": call, "toolMeta": {"code": "shell-report", "executionId": job}})
}

fn wake(id: &str) -> Value {
    json!({"role": "user", "content": "done", "meta": {"transcript": {"messageId": format!("wake-{id}"), "consumedExecutionIds": [id]}, "source": "task-notification"}})
}

/// `turns` whole turns before the send.
fn older(turns: usize) -> Vec<Value> {
    (0..turns).flat_map(|n| [prompt(&format!("old{n}")), answer("an older answer")]).collect()
}

/// A long session's rows are read back to the send's turn alone, and an update then reads only what the log gained.
#[test]
fn an_update_reads_only_what_the_log_gained() {
    let mut log = Log::of(&older(500));
    log.append(&[prompt("r1"), background_result("c1", "job-1"), answer("It runs.")]);
    let mut rows = ChainRows::new("r1");
    assert_eq!(log.update(&mut rows), [PAGE], "the send is on the newest page");
    let chain = rows.chain().expect("the send's chain");
    assert!(chain.task_ids.contains("job-1") && !chain.ambiguous);
    assert_eq!(log.update(&mut rows), [0], "nothing new");

    log.append(&[wake("job-1"), answer("It passed.")]);
    assert_eq!(log.update(&mut rows), [2]);
    let last = rows.chain().expect("the send's chain").answers.pop().expect("an answer");
    assert_eq!((last.id.as_str(), last.text.as_str()), ("wake-job-1", "It passed."));
    assert_eq!(rows.named_at(), Some(1000));
}

/// A send steered into a running turn takes that turn's own work: the rows are read back to the turn's prompt.
#[test]
fn a_steered_send_is_read_from_the_start_of_its_turn() {
    let mut log = Log::of(&older(100));
    log.append(&[prompt("r0"), background_result("c1", "job-1")]);
    log.append(&vec![json!({"role": "assistant", "content": "working"}); PAGE]);
    log.append(&[json!({"role": "user", "content": "and this", "meta": {"submissionIds": ["r1"]}}), answer("Both run.")]);
    let mut rows = ChainRows::new("r1");
    assert_eq!(log.update(&mut rows), [PAGE, PAGE]);
    let chain = rows.chain().expect("the send's chain");
    assert_eq!((chain.first.as_str(), chain.task_ids.contains("job-1")), ("r0", true));
}

/// The result of a call the turn let go of is amended later, below what was read since: its task joins the chain then. Until it
/// names one, the older rows are read too, which tell the work of the turns before.
#[test]
fn an_amended_row_is_read_again() {
    let mut log = Log::of(&older(100));
    let call = json!({"role": "assistant", "content": "", "toolCalls": [{"id": "c1", "name": "agent", "arguments": {"action": "spawn"}}]});
    log.append(&[prompt("r1"), call, json!({"role": "tool", "content": "moved to the background", "toolCallId": "c1"}), answer("Reviewing.")]);
    let mut rows = ChainRows::new("r1");
    assert_eq!(log.update(&mut rows).iter().sum::<usize>(), 204, "the whole log");
    assert!(rows.chain().expect("the send's chain").ambiguous);

    log.append(&[prompt("r2"), answer("Something else.")]);
    log.amend(202, json!({"role": "tool", "content": "started", "toolCallId": "c1", "agentTaskIds": ["t1"]}));
    assert_eq!(log.update(&mut rows), [3]);
    let chain = rows.chain().expect("the send's chain");
    assert!(chain.task_ids.contains("t1") && !chain.ambiguous);
}

/// What the session holds unsaved is read over the log, and is not kept: the next update reads it as it was stored.
#[test]
fn unsaved_messages_are_read_over_the_log() {
    let mut log = Log::of(&[prompt("r1")]);
    let mut rows = ChainRows::new("r1");
    let held = |amends| vec![UnsavedMessage { iid: "row1".into(), message: answer("All done."), amends }];
    let ended = Some(Outcome::Ended { status: "completed".into(), text: "All done.".into() });
    log.update_over(&mut rows, held(false));
    assert_eq!(rows.outcome(), ended, "the answer is not stored yet");
    log.append(&[json!({"role": "assistant", "content": "All done."})]);
    log.update_over(&mut rows, held(true));
    assert_eq!(rows.outcome(), ended, "its completion is not stored yet");
    log.update(&mut rows);
    assert_eq!(rows.outcome(), Some(Outcome::Open));
    log.amend(1, answer("All done."));
    log.update(&mut rows);
    assert_eq!(rows.outcome(), ended);
}

/// The answers of the send's chain as `rows` tell it, oldest first.
fn answers(rows: &ChainRows) -> Vec<String> {
    rows.chain().expect("the send's chain").answers.into_iter().map(|answer| answer.text).collect()
}

/// A rewind takes rows away: the log is read anew, and the turns after the point it went back to are gone.
#[test]
fn a_rewind_reads_the_log_anew() {
    let mut log = Log::of(&older(10));
    log.append(&[prompt("r1"), background_result("c1", "job-1"), answer("It runs."), wake("job-1"), answer("It passed.")]);
    let mut rows = ChainRows::new("r1");
    log.update(&mut rows);
    assert_eq!(answers(&rows), ["It runs.", "It passed."]);
    log.rewind(23);
    log.update(&mut rows);
    assert_eq!(answers(&rows), ["It runs."]);
}

/// A clear takes the send's own row away while the shell its turn started runs on: the rows read before it still tell the chain,
/// and the turn that shell wakes is of it. Rows first read after the clear tell none.
#[test]
fn a_send_whose_row_a_clear_took_away_keeps_its_chain() {
    let mut log = Log::of(&older(10));
    log.append(&[prompt("r1"), background_result("c1", "job-1"), answer("It runs.")]);
    let mut rows = ChainRows::new("r1");
    log.update(&mut rows);
    log.rewind(0);
    log.update(&mut rows);
    assert_eq!(answers(&rows), ["It runs."]);
    log.append(&[prompt("r2"), answer("Something else."), wake("job-1"), answer("It passed.")]);
    assert_eq!(log.update(&mut rows), [4], "only what the log gained");
    let chain = rows.chain().expect("the send's chain");
    assert!(chain.task_ids.contains("job-1") && !chain.ambiguous);
    assert_eq!(answers(&rows), ["It runs.", "It passed."]);

    let mut late = ChainRows::new("r1");
    log.update(&mut late);
    assert!(late.chain().is_none());
}

/// A send no turn has taken yet costs one read of the log, not one an update.
#[test]
fn a_send_not_taken_yet_is_looked_for_in_the_whole_log_once() {
    let mut log = Log::of(&older(100));
    let mut rows = ChainRows::new("r1");
    assert_eq!(log.update(&mut rows).iter().sum::<usize>(), 200);
    assert_eq!(log.update(&mut rows), [0]);
    log.append(&[prompt("r1"), answer("Done.")]);
    assert_eq!(log.update(&mut rows), [2]);
    assert!(rows.outcome().is_some());
}
