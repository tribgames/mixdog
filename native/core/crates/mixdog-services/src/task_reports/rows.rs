//! The stored rows a send's chain is read from. The model context cannot tell a chain: a compaction takes the send's prompt and
//! the calls that started its work out of it. The session's log keeps them, so the rows come from there, from the send's turn
//! on, and each update reads only what the log gained since the one before. A rewind or a clear past the send's prompt takes
//! them out of the log's history too, while the work they started goes on: the rows already read are kept then.

use std::collections::{BTreeMap, HashSet};

use mixdog_store::sqlite::rewind::MessageSpan;
use serde_json::Value;

use super::chain::{Chain, Launchers, Outcome, chain_row, decides_chain, submission_outcome, takes_submission, told_of, turn_chain};

/// How many messages one read toward the send's turn takes.
pub(super) const PAGE: usize = 64;

/// A model message of the session's log: its record's ordinal and id, and its body.
pub struct StoredMessage {
    pub ordinal: u64,
    pub iid: String,
    pub message: Value,
}

/// One read of a [`MessageSpan`] of the session's log.
pub struct LogRead {
    /// The history revision it was read at: one that takes rows away (a rewind, a clear) moves it.
    pub history_rev: u64,
    /// Every record below this ordinal could be read.
    pub tail_ordinal: u64,
    pub rows: Vec<StoredMessage>,
}

/// A message the session holds in memory unsaved; one that amends replaces the row it names.
pub struct UnsavedMessage {
    pub iid: String,
    pub message: Value,
    pub amends: bool,
}

/// The rows that tell the chain of one submission, kept between updates.
pub struct ChainRows {
    run_id: String,
    history_rev: u64,
    /// Where the log's end was read; `None` before the first read.
    tail: Option<u64>,
    /// Older rows are unread below this ordinal; `None` once the oldest is read.
    unread_below: Option<u64>,
    rows: BTreeMap<u64, (String, Value)>,
    /// The rows read before the history revision last moved, until the log is read anew.
    before: BTreeMap<u64, (String, Value)>,
    unsaved: Vec<UnsavedMessage>,
    /// What launched the work met so far ([`Self::learn_launchers`]); it never changes.
    pub(super) launchers: Launchers,
}

fn older(before: u64) -> MessageSpan {
    MessageSpan::Below { before, limit: PAGE }
}

impl ChainRows {
    pub fn new(run_id: &str) -> Self {
        Self {
            run_id: run_id.to_owned(),
            history_rev: 0,
            tail: None,
            unread_below: None,
            rows: BTreeMap::new(),
            before: BTreeMap::new(),
            unsaved: Vec::new(),
            launchers: Launchers::new(),
        }
    }

    /// Begins an update: the first span of the log to read. `unsaved` is what the session held unsaved before any of it is read,
    /// in accept order.
    pub fn begin(&mut self, mut unsaved: Vec<UnsavedMessage>) -> MessageSpan {
        for held in &mut unsaved {
            held.message = chain_row(&held.message);
        }
        self.unsaved = unsaved;
        self.tail.map_or_else(|| older(u64::MAX), MessageSpan::Since)
    }

    /// Takes the read of `span`: the next span to read, `None` once the rows are up to date.
    pub fn take(&mut self, span: MessageSpan, read: LogRead) -> Option<MessageSpan> {
        if self.tail.is_some() && read.history_rev != self.history_rev {
            (self.tail, self.unread_below) = (None, None);
            self.before.append(&mut self.rows);
            return Some(older(u64::MAX));
        }
        self.history_rev = read.history_rev;
        match span {
            MessageSpan::Since(_) => self.tail = Some(read.tail_ordinal),
            MessageSpan::Below { limit, .. } => {
                self.tail.get_or_insert(read.tail_ordinal);
                self.unread_below = read.rows.last().filter(|_| read.rows.len() == limit).map(|oldest| oldest.ordinal);
            }
        }
        self.rows.extend(read.rows.into_iter().map(|row| (row.ordinal, (row.iid, chain_row(&row.message)))));
        if let Some(before) = self.unread_below
            && !(self.named_at().is_some() && decides_chain(&self.messages(), &self.run_id))
        {
            return Some(older(before));
        }
        let mut before = std::mem::take(&mut self.before);
        if self.named_at().is_none() && before.values().any(|(_, message)| takes_submission(message, &self.run_id)) {
            before.append(&mut self.rows);
            self.rows = before;
        }
        None
    }

    /// The rows oldest first, the unsaved ones over them.
    fn messages(&self) -> Vec<Value> {
        let mut rows: Vec<(&str, &Value)> = self.rows.values().map(|(iid, message)| (iid.as_str(), message)).collect();
        for held in &self.unsaved {
            match rows.iter_mut().find(|(iid, _)| *iid == held.iid) {
                Some(row) => row.1 = &held.message,
                None if !held.amends => rows.push((held.iid.as_str(), &held.message)),
                None => {}
            }
        }
        rows.into_iter().map(|(_, message)| message.clone()).collect()
    }

    /// The ordinal of the stored message that took the submission.
    pub fn named_at(&self) -> Option<u64> {
        self.rows.iter().find(|(_, (_, message))| takes_submission(message, &self.run_id)).map(|(ordinal, _)| *ordinal)
    }

    /// Whether a rewind or a clear ever took rows out of the log's history, the submission's own maybe among them.
    pub fn rewound(&self) -> bool {
        self.history_rev > 0
    }

    /// Asks `launched_by` once for what launched each task the rows tell of or `work` names, and for what launched that; `None`
    /// from it: no record tells yet.
    pub(super) fn learn_launchers(&mut self, work: &[String], launched_by: impl Fn(&str) -> Option<Option<String>>) {
        let mut wanted: Vec<String> =
            self.rows.values().map(|(_, message)| message).chain(self.unsaved.iter().map(|held| &held.message)).flat_map(told_of).collect();
        wanted.extend_from_slice(work);
        let mut seen = HashSet::new();
        while let Some(task) = wanted.pop() {
            if !seen.insert(task.clone()) {
                continue;
            }
            if !self.launchers.contains_key(&task)
                && let Some(launcher) = launched_by(&task)
            {
                self.launchers.insert(task.clone(), launcher);
            }
            wanted.extend(self.launchers.get(&task).cloned().flatten());
        }
    }

    /// The submission's chain; `None` when no turn took it.
    pub fn chain(&self) -> Option<Chain> {
        turn_chain(&self.messages(), &self.run_id, &self.launchers)
    }

    /// How the turn that took the submission ended; `None` when no turn took it.
    pub fn outcome(&self) -> Option<Outcome> {
        submission_outcome(&self.messages(), &self.run_id)
    }
}
