//! The question copies a chat's approval queue holds for the sessions it handed work to
//! (`tui/session/tool-approval.mjs` `handoffQuestions` / `handoffRecords`), which the chat's actor
//! shows as the approvals section's `handoffQuestions`: told that they moved, it reads them here.
//!
//! A copy is `{ id, request }`: shown at its hand-off line for the user alone, outside the
//! queue of the chat's own requests, several at once. An answer given here is taken to the asking
//! session by the host that offered the copy. The last settled copy per asking session stays as an
//! answered record (its request with `record`, the result its `ask_user` call returned) until that
//! session asks again.
//!
//! This is the question half of Node's queue. The chat's own approvals and the mirrored cards of
//! other kinds belong to the approval book and are not held here: [`ApprovalQueue::offer`] and
//! [`ApprovalQueue::withdraw`] ignore a request that is not a question.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::Value;
use tokio::sync::Notify;

use super::delegated_host::{ApprovalQueue, Delegated};

struct Held {
    id: String,
    request: Value,
}

#[derive(Default)]
struct Lists {
    questions: Vec<Held>,
    records: Vec<Held>,
}

pub struct HandoffQuestions {
    session_id: String,
    /// Wakes the runtime these copies are of.
    moved: Arc<Notify>,
    lists: Mutex<Lists>,
    disposed: AtomicBool,
}

/// `String(request.sessionId || '')`.
fn asking_session(request: &Value) -> String {
    match request.get("sessionId") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | Some(Value::Bool(false)) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

impl HandoffQuestions {
    pub fn new(session_id: String, moved: Arc<Notify>) -> Arc<Self> {
        Arc::new(Self { session_id, moved, lists: Mutex::default(), disposed: AtomicBool::new(false) })
    }

    fn lists(&self) -> MutexGuard<'_, Lists> {
        self.lists.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The records, then the questions, each as its request.
    pub fn shown(&self) -> Vec<Value> {
        let lists = self.lists();
        lists.records.iter().chain(&lists.questions).map(|held| held.request.clone()).collect()
    }

    /// `dropHandoffRecordOf(sessionId)`.
    fn drop_record_of(lists: &mut Lists, session_id: &str) {
        if let Some(at) = lists.records.iter().position(|held| asking_session(&held.request) == session_id) {
            lists.records.remove(at);
        }
    }

    /// The closing branch of `denyAllToolApprovals`: the copies and records are dropped unanswered
    /// and silently with this runtime; the next runtime of the session adopts them again.
    pub fn close(&self) {
        self.disposed.store(true, Ordering::SeqCst);
        let mut lists = self.lists();
        lists.questions.clear();
        lists.records.clear();
    }
}

impl ApprovalQueue for HandoffQuestions {
    fn session_id(&self) -> String {
        self.session_id.clone()
    }

    fn disposed(&self) -> bool {
        self.disposed.load(Ordering::SeqCst)
    }

    /// `offerDelegatedApproval`, question branch.
    fn offer(&self, delegated: &Delegated) {
        if self.disposed() || delegated.session_id != self.session_id {
            return;
        }
        if delegated.request.get("kind").and_then(Value::as_str) != Some("question") {
            return;
        }
        let mut lists = self.lists();
        if lists.questions.iter().any(|held| held.id == delegated.id) {
            return;
        }
        Self::drop_record_of(&mut lists, &asking_session(&delegated.request));
        lists.questions.push(Held { id: delegated.id.clone(), request: delegated.request.clone() });
        self.moved.notify_one();
    }

    /// `withdrawDelegatedCopy`, question branch: the owner settled `id`. `result.record` (the
    /// string its `ask_user` call returned) keeps the copy as the answered record.
    fn withdraw(&self, id: &str, result: Option<&Value>) {
        let mut lists = self.lists();
        let Some(at) = lists.questions.iter().position(|held| held.id == id) else { return };
        let held = lists.questions.remove(at);
        if self.disposed() {
            return;
        }
        if let Some(record) = result.and_then(|result| result.get("record")).and_then(Value::as_str) {
            Self::drop_record_of(&mut lists, &asking_session(&held.request));
            let mut request = held.request.clone();
            request["record"] = Value::String(record.to_owned());
            lists.records.push(Held { id: id.to_owned(), request });
        }
        self.moved.notify_one();
    }
}
