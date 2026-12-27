//! The hub through its public path: a question is answered for a chat no runtime shows it in, and a late stop
//! of a thread's previous runtime leaves the reopened runtime's copies.

use std::sync::Arc;

use mixdog_core_api::ids::ThreadId;
use mixdog_core_session::session::delegated_host::{Delegated, DelegatedApprovalHost};
use mixdog_core_session::session::runtime_hooks::{HandoffQuestionsHub, RuntimeHooks};
use serde_json::json;

fn question(id: &str, to: &str) -> Delegated {
    Delegated {
        id: id.into(),
        session_id: to.into(),
        request: json!({ "id": id, "kind": "question", "sessionId": "task" }),
        answer: Arc::new(|_| Box::pin(async { Ok(true) })),
    }
}

#[tokio::test]
async fn a_question_is_answered_for_a_chat_no_runtime_shows_it_in() {
    let host = DelegatedApprovalHost::new();
    let hub = HandoffQuestionsHub::new(host.clone());
    let home = ThreadId::from("home".to_owned());
    host.delegate_approval(question("q1", "home"));
    assert_eq!(hub.waiting_questions(&home).len(), 1);
    assert!(hub.handed_question(&home, "q1").is_some());
    host.withdraw_delegated_approval("q1", None);
    assert!(hub.waiting_questions(&home).is_empty());
    assert!(hub.handed_question(&home, "q1").is_none());
}

/// A thread closed and reopened at once: the new runtime starts before the old one's stop lands. That stop names the old runtime
/// and leaves the reopened one's questions; its own stop drops them.
#[tokio::test]
async fn a_late_stop_of_the_previous_runtime_keeps_the_reopened_runtimes_questions() {
    let host = DelegatedApprovalHost::new();
    let hub = HandoffQuestionsHub::new(host.clone());
    let thread = ThreadId::from("home".to_owned());
    hub.started(&thread, 1, Arc::default());
    hub.started(&thread, 2, Arc::default());
    hub.stopped(&thread, 1);
    host.delegate_approval(question("q1", "home"));
    assert_eq!(hub.shown_questions(&thread, 1), None);
    assert_eq!(hub.shown_questions(&thread, 2).map(|shown| shown.len()), Some(1), "the reopened runtime still shows its questions");
    hub.stopped(&thread, 2);
    assert_eq!(hub.shown_questions(&thread, 2), None, "its own stop drops them");
}
