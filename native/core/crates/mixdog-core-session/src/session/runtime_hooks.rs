//! What follows a session runtime's life: Node's `createToolApproval` registers a chat's approval
//! queue with the delegated-approval host when the runtime is created, which offers it the requests
//! waiting for the chat (`adoptDelegatedApprovals`); closing the runtime unregisters it and drops its
//! copies. Here the actor tells [`RuntimeHooks`] when it starts and stops.

use std::sync::{Arc, Mutex, MutexGuard};

use mixdog_core_api::ids::ThreadId;
use serde_json::Value;
use tokio::sync::Notify;

use super::delegated_host::{Answer, CopyFor, Delegated, DelegatedApprovalHost, QueueHandle};
use super::handoff_questions::HandoffQuestions;

#[cfg(test)]
mod tests;

pub trait RuntimeHooks: Send + Sync {
    /// The thread's actor is running. `runtime` is the identity the actor minted for itself, unique in the process; its
    /// [`Self::stopped`] names the same, since a reopened thread's runtime can start before the earlier one's stop lands. `moved`
    /// wakes it when what [`Self::shown_questions`] answers moved.
    fn started(&self, thread: &ThreadId, runtime: u64, moved: Arc<Notify>);
    /// The thread's runtime `runtime` has stopped: what it held goes, never what a later runtime of the thread holds.
    fn stopped(&self, thread: &ThreadId, runtime: u64);
    /// The questions of other sessions the thread's runtime `runtime` shows now, the answered ones kept as records first; `None`
    /// when that runtime holds none.
    fn shown_questions(&self, thread: &ThreadId, runtime: u64) -> Option<Vec<Value>>;
    /// A thread asks its person a question: every chat that handed it work shows a copy, now and while it waits.
    fn question_asked(&self, asked: Delegated, copy_for: CopyFor);
    /// The question `id` is settled: its copies go. `result` is `{ approved, device, record? }`; the record keeps each copy as
    /// answered.
    fn question_settled(&self, id: &str, result: &Value);
    /// What answers the copy `id` that waits in `chat` (a room's log shows its members'), whether or not the chat is loaded; `None`
    /// when no such copy waits there.
    fn handed_question(&self, chat: &ThreadId, id: &str) -> Option<Answer>;
}

/// For a core that holds no handed-off question copies.
pub struct NoRuntimeHooks;

impl RuntimeHooks for NoRuntimeHooks {
    fn started(&self, _: &ThreadId, _: u64, _: Arc<Notify>) {}
    fn stopped(&self, _: &ThreadId, _: u64) {}
    fn shown_questions(&self, _: &ThreadId, _: u64) -> Option<Vec<Value>> {
        None
    }
    fn question_asked(&self, _: Delegated, _: CopyFor) {}
    fn question_settled(&self, _: &str, _: &Value) {}
    fn handed_question(&self, _: &ThreadId, _: &str) -> Option<Answer> {
        None
    }
}

/// A running runtime's copies: its thread, its identity and its queue.
type Held = (ThreadId, u64, Arc<HandoffQuestions>, QueueHandle);

/// The question copies of every running session runtime.
pub struct HandoffQuestionsHub {
    host: Arc<DelegatedApprovalHost>,
    held: Mutex<Vec<Held>>,
}

impl HandoffQuestionsHub {
    pub fn new(host: Arc<DelegatedApprovalHost>) -> Arc<Self> {
        Arc::new(Self { host, held: Mutex::default() })
    }

    fn held(&self) -> MutexGuard<'_, Vec<Held>> {
        self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The questions that wait in `chat`, each as its request, whether or not the chat is loaded.
    pub fn waiting_questions(&self, chat: &ThreadId) -> Vec<Value> {
        self.host.delegated_approvals_for(chat.as_str()).into_iter().map(|copy| copy.request).collect()
    }

    /// The thread's copies go, of runtime `runtime` only, or of whichever runtime holds them when `None`.
    fn let_go(&self, thread: &ThreadId, runtime: Option<u64>) {
        let gone = {
            let mut held = self.held();
            let at = held.iter().position(|(owner, number, _, _)| owner == thread && runtime.is_none_or(|runtime| *number == runtime));
            at.map(|at| held.remove(at))
        };
        if let Some((_, _, queue, handle)) = gone {
            queue.close();
            self.host.unregister_queue(&handle);
        }
    }
}

impl RuntimeHooks for HandoffQuestionsHub {
    fn started(&self, thread: &ThreadId, runtime: u64, moved: Arc<Notify>) {
        self.let_go(thread, None);
        let queue = HandoffQuestions::new(thread.as_str().to_owned(), moved);
        let handle = self.host.register_queue(queue.clone());
        self.held().push((thread.clone(), runtime, queue, handle));
    }

    fn stopped(&self, thread: &ThreadId, runtime: u64) {
        self.let_go(thread, Some(runtime));
    }

    fn shown_questions(&self, thread: &ThreadId, runtime: u64) -> Option<Vec<Value>> {
        self.held().iter().find(|(owner, number, _, _)| owner == thread && *number == runtime).map(|(_, _, queue, _)| queue.shown())
    }

    fn question_asked(&self, asked: Delegated, copy_for: CopyFor) {
        self.host.delegate_to_handoffs(asked, copy_for);
    }

    fn question_settled(&self, id: &str, result: &Value) {
        self.host.withdraw_delegated_approval(id, Some(result));
    }

    fn handed_question(&self, chat: &ThreadId, id: &str) -> Option<Answer> {
        self.host.answer_of(id, |owner| shown_in(owner, chat))
    }
}

/// Whether the copies that wait for `owner` are shown in `chat`: its own, or the log of the room it is a member of.
fn shown_in(owner: &str, chat: &ThreadId) -> bool {
    owner == chat.as_str() || super::delegation::room_log_surface(owner).as_ref() == Some(chat)
}
