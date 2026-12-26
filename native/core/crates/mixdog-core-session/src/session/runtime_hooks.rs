//! What follows a session runtime's life: Node's `createToolApproval` registers a chat's approval
//! queue with the delegated-approval host when the runtime is created and adopts the requests
//! waiting for it (`adoptDelegatedApprovals`); closing the runtime unregisters it and drops its
//! copies. Here the actor tells [`RuntimeHooks`] when it starts and stops.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::threads::ThreadState;
use serde_json::Value;

use super::delegated_host::{Answer, ApprovalQueue, CopyFor, Delegated, DelegatedApprovalHost, QueueHandle};
use super::handoff_questions::{HandoffQuestions, SectionPublisher};

#[cfg(test)]
mod tests;

pub trait RuntimeHooks: Send + Sync {
    /// The thread's actor is running (called on its task, so a tokio runtime is current). `runtime` is the identity the actor
    /// minted for itself, unique in the process; its [`Self::stopped`] names the same, since a reopened thread's runtime can start
    /// before the earlier one's stop lands.
    fn started(&self, thread: &ThreadId, runtime: u64);
    /// The thread's runtime `runtime` has stopped: what it held goes, never what a later runtime of the thread holds.
    fn stopped(&self, thread: &ThreadId, runtime: u64);
    /// A thread asks its person a question: every chat that handed it work shows a copy, now and while it waits.
    fn question_asked(&self, asked: Delegated, copy_for: CopyFor);
    /// The question `id` is settled: its copies go. `result` is `{ approved, device, record? }`; the record keeps each copy as
    /// answered.
    fn question_settled(&self, id: &str, result: &Value);
    /// What answers the copy `id` that `chat` shows (a room's log shows its members'); `None` when it shows no such copy.
    fn handed_question(&self, chat: &ThreadId, id: &str) -> Option<Answer>;
}

/// For a core that holds no handed-off question copies.
pub struct NoRuntimeHooks;

impl RuntimeHooks for NoRuntimeHooks {
    fn started(&self, _: &ThreadId, _: u64) {}
    fn stopped(&self, _: &ThreadId, _: u64) {}
    fn question_asked(&self, _: Delegated, _: CopyFor) {}
    fn question_settled(&self, _: &str, _: &Value) {}
    fn handed_question(&self, _: &ThreadId, _: &str) -> Option<Answer> {
        None
    }
}

/// A running runtime's copies: its thread, its identity and its queue.
type Held = (ThreadId, u64, Arc<HandoffQuestions>, QueueHandle);

/// The question copies of every running session runtime. The section feed (`ThreadState`) is built
/// over the session directory, which is built over the deps that carry this hook, so it is bound
/// afterwards; a runtime that starts before the bind holds no copies.
pub struct HandoffQuestionsHub {
    host: Arc<DelegatedApprovalHost>,
    threads: OnceLock<Arc<dyn ThreadState>>,
    held: Mutex<Vec<Held>>,
    /// The publishers' drain tasks, for the tests to await.
    #[cfg(any(test, feature = "test-support"))]
    publishers: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl HandoffQuestionsHub {
    pub fn new(host: Arc<DelegatedApprovalHost>) -> Arc<Self> {
        Arc::new(Self {
            host,
            threads: OnceLock::new(),
            held: Mutex::default(),
            #[cfg(any(test, feature = "test-support"))]
            publishers: Mutex::default(),
        })
    }

    /// Takes the drain tasks of every publisher started so far.
    #[cfg(any(test, feature = "test-support"))]
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "used by this crate's unit tests; compiled for test-support so the hooks around it behave as in a test build")
    )]
    fn take_publishers(&self) -> Vec<tokio::task::JoinHandle<()>> {
        std::mem::take(&mut *self.publishers.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    /// Binds the section feed; a second bind is refused.
    pub fn bind(&self, threads: Arc<dyn ThreadState>) -> Result<(), Arc<dyn ThreadState>> {
        self.threads.set(threads)
    }

    fn held(&self) -> MutexGuard<'_, Vec<Held>> {
        self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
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
    fn started(&self, thread: &ThreadId, runtime: u64) {
        let Some(threads) = self.threads.get() else { return };
        self.let_go(thread, None);
        let id = thread.as_str().to_owned();
        let (publisher, task) = SectionPublisher::start(threads.clone(), thread.clone());
        #[cfg(any(test, feature = "test-support"))]
        self.publishers.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(task);
        #[cfg(not(any(test, feature = "test-support")))]
        drop(task);
        let queue = HandoffQuestions::new(Arc::new(move || id.clone()), Arc::new(publisher));
        let handle = self.host.register_queue(queue.clone());
        self.held().push((thread.clone(), runtime, queue.clone(), handle));
        for delegated in self.host.delegated_approvals_for(thread.as_str()) {
            queue.offer(&delegated);
        }
    }

    fn stopped(&self, thread: &ThreadId, runtime: u64) {
        self.let_go(thread, Some(runtime));
    }

    fn question_asked(&self, asked: Delegated, copy_for: CopyFor) {
        self.host.delegate_to_handoffs(asked, copy_for);
    }

    fn question_settled(&self, id: &str, result: &Value) {
        self.host.withdraw_delegated_approval(id, Some(result));
    }

    fn handed_question(&self, chat: &ThreadId, id: &str) -> Option<Answer> {
        let queues: Vec<_> = self.held().iter().filter(|(owner, ..)| shown_in(owner, chat)).map(|(_, _, queue, _)| queue.clone()).collect();
        queues.iter().find_map(|queue| queue.answer_of(id))
    }
}

/// Whether the copies `owner` holds are shown in `chat`: its own, or the log of the room it is a member of.
fn shown_in(owner: &ThreadId, chat: &ThreadId) -> bool {
    owner == chat || super::delegation::room_log_surface(owner.as_str()).as_ref() == Some(chat)
}
