//! The hub follows a runtime's life: a started thread shows the copies of its hand-offs (waiting
//! ones included), an answered copy leaves, a stopped thread shows none.

use std::sync::Arc;

use mixdog_core_api::ids::ThreadId;
use serde_json::json;
use tokio::sync::Notify;

use super::{HandoffQuestionsHub, RuntimeHooks};
use crate::session::delegated_host::{Delegated, DelegatedApprovalHost};

fn question(id: &str, to: &str) -> Delegated {
    Delegated {
        id: id.into(),
        session_id: to.into(),
        request: json!({ "id": id, "kind": "question", "sessionId": "task" }),
        answer: Arc::new(|_| Box::pin(async { Ok(true) })),
    }
}

#[tokio::test]
async fn a_runtime_shows_the_questions_waiting_for_it_and_those_that_come_until_it_stops() {
    let host = DelegatedApprovalHost::new();
    let hub = HandoffQuestionsHub::new(host.clone());
    let thread = ThreadId::from("home".to_owned());
    let moved = Arc::new(Notify::new());
    let ids = || hub.shown_questions(&thread, 1).map(|shown| shown.iter().map(|request| request["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>());
    let shows = |ids: Option<Vec<String>>, want: &[&str]| assert_eq!(ids.expect("a running runtime"), want);

    // Waiting before the runtime exists: adopted when it starts.
    host.delegate_approval(question("q1", "home"));
    hub.started(&thread, 1, moved.clone());
    moved.notified().await;
    shows(ids(), &["q1"]);

    host.delegate_approval(question("q2", "home"));
    host.delegate_approval(question("elsewhere", "other"));
    moved.notified().await;
    shows(ids(), &["q1", "q2"]);

    // Answered here: the owner settles it, and the copy leaves.
    assert!(hub.handed_question(&thread, "q1").is_some());
    hub.question_settled("q1", &json!({ "approved": true, "device": "PC" }));
    assert!(hub.handed_question(&thread, "q1").is_none());
    moved.notified().await;
    shows(ids(), &["q2"]);

    // Stopped: nothing more is shown. What waits is answered all the same.
    hub.stopped(&thread, 1);
    host.delegate_approval(question("q3", "home"));
    assert_eq!(ids(), None);
    assert!(hub.handed_question(&thread, "q2").is_some());
    assert!(hub.handed_question(&ThreadId::from("other".to_owned()), "q2").is_none(), "another chat does not answer it");
}
